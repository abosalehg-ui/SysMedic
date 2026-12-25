//! The transaction journal: an append-only record of applied fixes that
//! powers `undo`. Stored as JSON at a path the caller chooses
//! (`/var/lib/sysmedic/journal.json` for the privileged helper).

use std::io::Write as _;
use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};
use sysmedic_core::fix::FixCommand;

/// Why a journal operation failed. Typed so callers can distinguish a corrupt
/// file (user intervention needed) from plain I/O trouble.
#[derive(Debug, thiserror::Error)]
pub enum JournalError {
    #[error("corrupt journal at {path}: {source}")]
    Corrupt {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },
    #[error("cannot access {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("another SysMedic fix is being applied or undone; try again when it has finished")]
    Busy,
}

/// How far an entry got. Written **before** the fix runs, so a crash or a
/// failed journal write can never leave a change on the system that the
/// journal has no record of.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum EntryState {
    /// Recorded, but the commands had not finished when this was written.
    /// Either they are still running, or the process died partway.
    Pending,
    /// Every command completed successfully.
    #[default]
    Applied,
    /// A command failed; the fix may be partially applied.
    Failed,
}

/// One applied fix, with everything needed to undo it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct JournalEntry {
    pub fix_id: String,
    pub title: String,
    pub applied_at: String,
    pub reversible: bool,
    pub undo: Vec<FixCommand>,
    /// The setting the fix overwrote, so `undo` can put the user's own value
    /// back rather than a hardcoded default. Validated by the fix before use —
    /// this file is on disk and `undo` runs as root. `None` for fixes that
    /// replace no setting, and for entries written by older versions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restore: Option<String>,
    /// Set once the entry has been undone, so it is not undone twice.
    #[serde(default)]
    pub undone: bool,
    /// Defaults to `Applied` so journals written by older versions (which had
    /// no such field, and only ever recorded completed fixes) still load.
    #[serde(default)]
    pub state: EntryState,
}

/// The persisted list of applied fixes.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Journal {
    #[serde(skip)]
    path: PathBuf,
    /// Held for as long as this journal may be written; see
    /// [`Journal::open_exclusive`].
    #[serde(skip)]
    _lock: Option<std::fs::File>,
    entries: Vec<JournalEntry>,
}

impl Journal {
    /// Load the journal at `path`, or an empty one if it does not exist.
    ///
    /// A journal that does not parse is **moved aside** (to
    /// `journal.json.corrupt-<unix time>`) and an empty one started, with a
    /// line on stderr saying so. Refusing to load it meant the privileged
    /// helper refused every `apply` and `undo` from then on, and the only way
    /// out was deleting the file by hand as root — the audit record is kept
    /// under the new name, nothing is lost, and fixes keep working. When the
    /// file cannot be moved (an unprivileged reader looking at the system
    /// journal, say) the corruption is reported as before.
    pub fn load(path: impl AsRef<Path>) -> Result<Self, JournalError> {
        let path = path.as_ref().to_path_buf();
        let entries = match std::fs::read_to_string(&path) {
            Ok(raw) => match serde_json::from_str(&raw) {
                Ok(entries) => entries,
                Err(source) => {
                    let aside = corrupt_sibling(&path);
                    if std::fs::rename(&path, &aside).is_err() {
                        return Err(JournalError::Corrupt { path, source });
                    }
                    eprintln!(
                        "sysmedic: the fix journal at {} could not be read ({source}); it was \
                         moved to {} and a new one started",
                        path.display(),
                        aside.display()
                    );
                    Vec::new()
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(JournalError::Io { path, source: e }),
        };
        Ok(Journal {
            path,
            _lock: None,
            entries,
        })
    }

    /// Load the journal at `path` for writing, keeping every other writer out
    /// until the returned value is dropped.
    ///
    /// A save rewrites the whole file, so two fixes applied at once (the GUI
    /// and a terminal, say) each saved their own copy and the later one erased
    /// the other's entry: a change on the system with no way to undo it. The
    /// lock is taken **before** the file is read. It fails with
    /// [`JournalError::Busy`] instead of waiting, because the other fix may
    /// legitimately take ten minutes.
    pub fn open_exclusive(path: impl AsRef<Path>) -> Result<Self, JournalError> {
        use std::os::fd::AsRawFd as _;
        let path = path.as_ref();
        let lock_path = path.with_extension("lock");
        let io = |source| JournalError::Io {
            path: lock_path.clone(),
            source,
        };
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(io)?;
        }
        let file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&lock_path)
            .map_err(io)?;
        // SAFETY: flock on a descriptor `file` owns for the whole call.
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            let error = std::io::Error::last_os_error();
            return Err(match error.kind() {
                std::io::ErrorKind::WouldBlock => JournalError::Busy,
                _ => io(error),
            });
        }
        let mut journal = Self::load(path)?;
        journal._lock = Some(file);
        Ok(journal)
    }

    pub fn entries(&self) -> &[JournalEntry] {
        &self.entries
    }

    /// Append an entry and persist.
    pub fn record(&mut self, entry: JournalEntry) -> Result<(), JournalError> {
        self.entries.push(entry);
        self.save()
    }

    /// Record the *intent* to apply a fix, before any command runs, and return
    /// the entry's index.
    ///
    /// This is the write-ahead half of the apply protocol. Recording after the
    /// commands ran meant a failing journal write (a full `/var`, which is a
    /// very live possibility in a tool people reach for *because* their disk
    /// is full) left the system changed with nothing to undo it — the user saw
    /// an error and reasonably concluded nothing had happened.
    pub fn record_pending(&mut self, entry: JournalEntry) -> Result<usize, JournalError> {
        self.entries.push(JournalEntry {
            state: EntryState::Pending,
            ..entry
        });
        self.save()?;
        Ok(self.entries.len() - 1)
    }

    /// Move the entry at `index` to its terminal state and persist.
    pub fn finish(&mut self, index: usize, state: EntryState) -> Result<(), JournalError> {
        if let Some(entry) = self.entries.get_mut(index) {
            entry.state = state;
        }
        self.save()
    }

    /// The most recent entry that can still be undone.
    ///
    /// A `Failed` or still-`Pending` entry is undoable too: those are exactly
    /// the cases where the system may have been changed halfway and the user
    /// most needs a way back. Only an already-undone or irreversible entry is
    /// skipped.
    pub fn last_undoable(&self) -> Option<(usize, &JournalEntry)> {
        self.entries
            .iter()
            .enumerate()
            .rev()
            .find(|(_, e)| e.reversible && !e.undone)
    }

    /// Mark the entry at `index` undone and persist.
    pub fn mark_undone(&mut self, index: usize) -> Result<(), JournalError> {
        if let Some(entry) = self.entries.get_mut(index) {
            entry.undone = true;
        }
        self.save()
    }

    fn save(&self) -> Result<(), JournalError> {
        let io = |p: &Path| {
            let path = p.to_path_buf();
            move |e: std::io::Error| JournalError::Io { path, source: e }
        };
        let dir = self.path.parent().unwrap_or_else(|| Path::new("."));
        std::fs::create_dir_all(dir).map_err(io(dir))?;
        // What this file needs is **integrity, not secrecy**, and the two pull
        // in opposite directions here.
        //
        // Integrity: only root may write it. For the privileged helper the
        // directory is `/var/lib/sysmedic`, owned by root, so 0755 already
        // means no unprivileged user can plant or rewrite `journal.json` —
        // and `undo` ignores the commands stored in it anyway, rebuilding them
        // from the compiled-in registry, with the one value it does read
        // (`restore`) validated by the fix before use.
        //
        // Secrecy bought nothing: the contents are fix ids, timestamps and a
        // snapd retention count. But 0700/0600 meant the unprivileged GUI and
        // CLI could not read the journal the helper writes, so `sysmedic undo`
        // previewed "Nothing to undo" for fixes that were sitting in it, and
        // the GUI could offer no undo at all.
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o755));

        let json = serde_json::to_string_pretty(&self.entries).expect("entries serialize");

        // Write to a sibling temp file with 0644 and O_NOFOLLOW, then rename
        // into place. The rename is atomic (readers never see a half-written
        // journal) and O_NOFOLLOW refuses a pre-planted symlink at the temp
        // path, closing the TOCTOU/symlink-overwrite window.
        let tmp = dir.join(format!(".journal.{}.tmp", std::process::id()));
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o644)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&tmp)
            .map_err(io(&tmp))?;
        file.write_all(json.as_bytes()).map_err(io(&tmp))?;
        drop(file);
        std::fs::rename(&tmp, &self.path).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            JournalError::Io {
                path: self.path.clone(),
                source: e,
            }
        })?;
        // A journal written by an older version arrived here as 0600 and would
        // keep it: the rename replaces the file, so the mode comes from the
        // temp file — but say it explicitly rather than depend on that, the
        // way `paths::write_private` does for the opposite direction.
        let _ = std::fs::set_permissions(&self.path, std::fs::Permissions::from_mode(0o644));
        Ok(())
    }
}

/// Where a journal that failed to parse is moved: a sibling named after the
/// moment it was set aside, so repeated corruption never overwrites an
/// earlier record.
fn corrupt_sibling(path: &Path) -> PathBuf {
    let stamp = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "journal.json".into());
    path.with_file_name(format!("{name}.corrupt-{stamp}"))
}

/// An RFC3339 timestamp for `applied_at`.
pub fn now_rfc3339() -> String {
    humantime::format_rfc3339_seconds(SystemTime::now()).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, reversible: bool) -> JournalEntry {
        JournalEntry {
            fix_id: id.into(),
            title: id.into(),
            applied_at: "2026-07-23T00:00:00Z".into(),
            reversible,
            undo: if reversible {
                vec![FixCommand::new("ufw", &["disable"])]
            } else {
                vec![]
            },
            restore: None,
            undone: false,
            state: EntryState::Applied,
        }
    }

    #[test]
    fn records_and_reloads() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sysmedic/journal.json");
        let mut j = Journal::load(&path).unwrap();
        j.record(entry("fix.enable_ufw", true)).unwrap();
        let reloaded = Journal::load(&path).unwrap();
        assert_eq!(reloaded.entries().len(), 1);
        assert_eq!(reloaded.entries()[0].fix_id, "fix.enable_ufw");
    }

    #[test]
    fn last_undoable_skips_irreversible_and_undone() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("journal.json");
        let mut j = Journal::load(&path).unwrap();
        j.record(entry("fix.enable_ufw", true)).unwrap();
        j.record(entry("fix.apt_clean", false)).unwrap();
        // Most recent undoable is the ufw entry, not the irreversible clean.
        let (idx, e) = j.last_undoable().unwrap();
        assert_eq!(e.fix_id, "fix.enable_ufw");
        j.mark_undone(idx).unwrap();
        // Now nothing is left to undo.
        assert!(j.last_undoable().is_none());
    }

    #[cfg(unix)]
    #[test]
    fn the_journal_is_readable_by_the_unprivileged_ui() {
        // 0600/0700 made `sysmedic undo` and the GUI blind to every fix the
        // privileged helper had applied. The file is owned by root in the real
        // deployment; being world-*readable* is the point, not an oversight.
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sysmedic/journal.json");
        let mut j = Journal::load(&path).unwrap();
        j.record(entry("fix.enable_ufw", true)).unwrap();

        let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&path), 0o644, "journal is not readable by the UI");
        assert_eq!(
            mode(path.parent().unwrap()),
            0o755,
            "state dir is not traversable"
        );
    }

    #[cfg(unix)]
    #[test]
    fn an_existing_private_journal_is_opened_up_on_the_next_write() {
        // Upgrading from a version that wrote 0600 must not leave the UI
        // locked out of its own journal forever.
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("journal.json");
        std::fs::write(&path, "[]").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();

        let mut j = Journal::load(&path).unwrap();
        j.record(entry("fix.enable_ufw", true)).unwrap();
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o644
        );
    }

    #[test]
    fn a_corrupt_journal_is_set_aside_not_fatal() {
        // The helper must not be wedged for good by one unparseable file:
        // the record is preserved under a sibling name and a fresh journal
        // starts, so the next apply (and its write-ahead entry) succeeds.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("journal.json");
        std::fs::write(&path, "{ this is not json").unwrap();

        let mut j = Journal::load(&path).expect("corruption is recovered from");
        assert!(j.entries().is_empty());
        j.record(entry("fix.enable_ufw", true)).unwrap();
        assert_eq!(Journal::load(&path).unwrap().entries().len(), 1);

        let aside: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with("journal.json.corrupt-"))
            .collect();
        assert_eq!(aside.len(), 1, "the corrupt file was not kept: {aside:?}");
        assert_eq!(
            std::fs::read_to_string(dir.path().join(&aside[0])).unwrap(),
            "{ this is not json"
        );
    }

    #[test]
    fn missing_file_loads_empty() {
        let dir = tempfile::tempdir().unwrap();
        let j = Journal::load(dir.path().join("nope.json")).unwrap();
        assert!(j.entries().is_empty());
    }

    #[test]
    fn only_one_writer_at_a_time() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub/journal.json");
        let mut first = Journal::open_exclusive(&path).unwrap();
        assert!(matches!(
            Journal::open_exclusive(&path),
            Err(JournalError::Busy)
        ));
        first.record(entry("fix.a", true)).unwrap();
        // Readers (the undo preview) are never kept out.
        assert_eq!(Journal::load(&path).unwrap().entries().len(), 1);
        drop(first);
        // The next writer starts from what the first one saved.
        let second = Journal::open_exclusive(&path).unwrap();
        assert_eq!(second.entries().len(), 1);
    }
}
