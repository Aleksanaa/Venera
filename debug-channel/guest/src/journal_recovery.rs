//! Open the journal and recover committed corruption.

use crate::history::RecoveryOpen;
use crate::journal::{has_journal_files, is_committed_corruption, Journal, RetentionPolicy};
#[cfg(any(test, unix))]
use std::fs;
use std::{io, path::Path};
use venera_debug_protocol::v1::{Gap, HistoryEvent};

#[cfg(test)]
pub(crate) fn open(
    root: &Path,
    initial_id: String,
    policy: RetentionPolicy,
    filetime: u64,
    boot_id: impl FnOnce() -> io::Result<String>,
) -> io::Result<Journal> {
    open_with_recovery(root, initial_id, policy, filetime, boot_id).map(|opened| opened.journal)
}

#[cfg(test)]
fn open_with_recovery(
    root: &Path,
    initial_id: String,
    policy: RetentionPolicy,
    filetime: u64,
    boot_id: impl FnOnce() -> io::Result<String>,
) -> io::Result<RecoveryOpen> {
    open_with_directories(
        root,
        initial_id,
        policy,
        filetime,
        boot_id,
        |path, create| {
            if create {
                fs::create_dir_all(path)?;
                Ok(Some(()))
            } else {
                Ok(directory_exists(path)?.then_some(()))
            }
        },
    )
}

/// The directory provider returns a guard for each verified leaf; creation also supplies a guard.
pub(crate) fn open_with_directories<G>(
    root: &Path,
    initial_id: String,
    policy: RetentionPolicy,
    filetime: u64,
    boot_id: impl FnOnce() -> io::Result<String>,
    directory: impl Fn(&Path, bool) -> io::Result<Option<G>>,
) -> io::Result<RecoveryOpen> {
    let name = root.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    let mut sibling = name.to_os_string();
    sibling.push(".quarantine");
    let quarantine = root.with_file_name(sibling);
    let live = directory(root, false)?;
    let preserved = directory(&quarantine, false)?;
    if live.is_none() && preserved.is_some() && !has_journal_files(&quarantine)? {
        return Err(occupied(&quarantine));
    }
    let provision = || {
        directory(root, true)?.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("Journal directory is missing: {}", root.display()),
            )
        })
    };
    let live = match live {
        Some(live) => live,
        None => provision()?,
    };

    let replacement_id = || format!("recovered-{filetime:016x}-{:08x}", std::process::id());
    let id = if preserved.is_some() {
        replacement_id()
    } else {
        initial_id
    };
    let (mut journal, moved, _live) = match Journal::open(root, id, policy.clone()) {
        Ok(journal) => (journal, false, live),
        Err(error) if is_committed_corruption(&error) => {
            if preserved.is_some() {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    format!("{}; {error}", occupied(&quarantine)),
                ));
            }
            drop(live);
            rename_to_quarantine(root, &quarantine)?;
            sync_parent(root)?;
            let replacement = provision()?;
            (
                Journal::open(root, replacement_id(), policy)?,
                true,
                replacement,
            )
        }
        Err(error) => return Err(error),
    };

    // Opening a fresh root publishes an empty manifest before the ordinary append.
    // The sibling survives that window; the marker commit advances high water to one.
    let range = journal.range()?;
    let interruption_recorded = range.high_water.0 == 0
        && (moved || preserved.is_some() && has_journal_files(&quarantine)?);
    if interruption_recorded {
        journal.append(
            &boot_id()?,
            filetime.saturating_sub(116_444_736_000_000_000) / 10_000,
            true,
            HistoryEvent::Gap {
                gap: Gap {
                    stream_id: range.journal_id,
                    reason: "history_interrupted".into(),
                    count: None,
                    first_seq: None,
                    last_seq: None,
                },
            },
        )?;
    }
    if moved || preserved.is_some() {
        sync_parent(root)?;
    }
    Ok(RecoveryOpen {
        journal,
        interruption_recorded,
    })
}

fn occupied(path: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::AlreadyExists,
        format!("journal quarantine is occupied: {}", path.display()),
    )
}

#[cfg(test)]
fn directory_exists(path: &Path) -> io::Result<bool> {
    let info = match fs::symlink_metadata(path) {
        Ok(info) => info,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if info.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "journal path is a reparse point",
            ));
        }
    }
    if info.file_type().is_symlink() || !info.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "journal path is not a plain directory",
        ));
    }
    Ok(true)
}

fn sync_parent(_root: &Path) -> io::Result<()> {
    #[cfg(unix)]
    fs::File::open(
        _root
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new(".")),
    )?
    .sync_all()?;
    Ok(())
}

#[cfg(windows)]
fn rename_to_quarantine(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_WRITE_THROUGH};
    let source: Vec<u16> = from.as_os_str().encode_wide().chain(Some(0)).collect();
    let destination: Vec<u16> = to.as_os_str().encode_wide().chain(Some(0)).collect();
    if unsafe {
        MoveFileExW(
            source.as_ptr(),
            destination.as_ptr(),
            MOVEFILE_WRITE_THROUGH,
        )
    } == 0
    {
        let error = io::Error::last_os_error();
        return Err(io::Error::new(
            error.kind(),
            format!("Moving journal to {} failed: {error}", to.display()),
        ));
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn rename_to_quarantine(from: &Path, to: &Path) -> io::Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let from = CString::new(from.as_os_str().as_bytes())?;
    let to = CString::new(to.as_os_str().as_bytes())?;
    if unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    } == -1
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(not(any(windows, target_os = "linux")))]
fn rename_to_quarantine(_: &Path, _: &Path) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(all(test, any(windows, target_os = "linux")))]
mod tests {
    use super::*;
    use std::{
        path::PathBuf,
        sync::atomic::{AtomicUsize, Ordering},
    };
    use venera_debug_protocol::v1::{DecimalU64, HistoryRead};

    const NOW: u64 = 116_444_736_001_230_000;
    const SEGMENT: &str = "00000000000000000001.jsonl";

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let path = std::env::temp_dir().join(format!(
                "journal-startup-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&path).unwrap();
            let fixture = Self(path);
            let mut journal = Journal::open(
                fixture.root(),
                "previous-journal",
                RetentionPolicy::default(),
            )
            .unwrap();
            journal
                .append(
                    "42",
                    42,
                    true,
                    HistoryEvent::Gap {
                        gap: Gap {
                            stream_id: "capture".into(),
                            reason: "example".into(),
                            count: Some(DecimalU64(2)),
                            first_seq: None,
                            last_seq: None,
                        },
                    },
                )
                .unwrap();
            journal.close().unwrap();
            fixture
        }

        fn root(&self) -> PathBuf {
            self.0.join("history")
        }

        fn quarantine(&self) -> PathBuf {
            self.0.join("history.quarantine")
        }

        fn open(&self) -> io::Result<Journal> {
            open(
                &self.root(),
                "service-start".into(),
                RetentionPolicy::default(),
                NOW,
                || Ok("42".into()),
            )
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn replacement_directory_error_preserves_quarantined_history() {
        let fixture = Fixture::new();
        let root = fixture.root();
        let metadata = fs::read(root.join("metadata.json")).unwrap();
        fs::remove_file(root.join(SEGMENT)).unwrap();

        let result = open_with_directories(
            &root,
            "service-start".into(),
            RetentionPolicy::default(),
            NOW,
            || Ok("42".into()),
            |path, create| {
                if create {
                    Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "diagnostic directory unavailable",
                    ))
                } else {
                    Ok(directory_exists(path)?.then_some(()))
                }
            },
        );
        assert_eq!(
            result.err().unwrap().to_string(),
            "diagnostic directory unavailable"
        );
        assert_eq!(
            fs::read(fixture.quarantine().join("metadata.json")).unwrap(),
            metadata
        );
        assert!(!root.exists());
        assert_marker(fixture.open().unwrap());
    }

    fn assert_marker(journal: Journal) -> String {
        let range = journal.range().unwrap();
        assert_eq!(range.oldest.0, 1);
        assert_eq!(range.high_water.0, 1);
        assert_ne!(range.journal_id, "previous-journal");
        assert!(range.journal_id.len() <= 35);
        let page = journal
            .read(
                HistoryRead {
                    after: None,
                    through: None,
                    limit: 10,
                },
                4096,
            )
            .unwrap();
        assert_eq!(page.records.len(), 1);
        let record = &page.records[0];
        assert_eq!(record.cursor.position.0, 1);
        assert_eq!(record.cursor.journal_id, range.journal_id);
        assert_eq!(record.boot_id, "42");
        assert_eq!(record.recorded_at_ms.0, 123);
        assert_eq!(
            record.event,
            HistoryEvent::Gap {
                gap: Gap {
                    stream_id: range.journal_id.clone(),
                    reason: "history_interrupted".into(),
                    count: None,
                    first_seq: None,
                    last_seq: None,
                },
            }
        );
        journal.close().unwrap();
        range.journal_id
    }

    #[test]
    fn committed_segment_damage_preserves_the_original_directory_and_starts_a_new_history() {
        for bytes in [Some(b"short".to_vec()), None] {
            let fixture = Fixture::new();
            let root = fixture.root();
            let metadata = fs::read(root.join("metadata.json")).unwrap();
            let segment = root.join(SEGMENT);
            match &bytes {
                Some(bytes) => fs::write(&segment, bytes).unwrap(),
                None => fs::remove_file(&segment).unwrap(),
            }
            fs::write(root.join("metadata.pending"), b"unpublished work").unwrap();
            fs::write(root.join("notes.txt"), b"operator data").unwrap();

            let id = assert_marker(fixture.open().unwrap());
            let quarantine = fixture.quarantine();
            assert_eq!(
                fs::read(quarantine.join("metadata.json")).unwrap(),
                metadata
            );
            assert_eq!(
                fs::read(quarantine.join("metadata.pending")).unwrap(),
                b"unpublished work"
            );
            assert_eq!(
                fs::read(quarantine.join("notes.txt")).unwrap(),
                b"operator data"
            );
            match bytes {
                Some(bytes) => assert_eq!(fs::read(quarantine.join(SEGMENT)).unwrap(), bytes),
                None => assert_eq!(
                    fs::read(quarantine.join(SEGMENT)).unwrap_err().kind(),
                    io::ErrorKind::NotFound
                ),
            }
            assert_eq!(assert_marker(fixture.open().unwrap()), id);
        }
    }

    #[test]
    fn interrupted_replacement_resumes_before_and_after_empty_manifest_publication() {
        let fixture = Fixture::new();
        fs::remove_file(fixture.root().join(SEGMENT)).unwrap();
        fs::rename(fixture.root(), fixture.quarantine()).unwrap();
        let first = open(
            &fixture.root(),
            "service-start".into(),
            RetentionPolicy::default(),
            NOW,
            || Err(io::ErrorKind::PermissionDenied.into()),
        );
        assert_eq!(first.err().unwrap().kind(), io::ErrorKind::PermissionDenied);
        // The first marker's staged bytes can survive a stop before its manifest is published.
        fs::write(fixture.root().join(SEGMENT), b"partial marker").unwrap();
        let id = assert_marker(fixture.open().unwrap());
        assert_eq!(assert_marker(fixture.open().unwrap()), id);
    }

    #[test]
    fn owner_recovers_startup_and_later_storage_episodes_with_one_marker_each() {
        use crate::{history::History, journal::JournalInput};
        use std::{
            sync::Arc,
            thread,
            time::{Duration, Instant},
        };

        let fixture = Fixture::new();
        let root = fixture.root();
        let quarantine = fixture.quarantine();
        fs::remove_file(root.join(SEGMENT)).unwrap();
        fs::write(&quarantine, b"temporary obstruction").unwrap();

        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (history, worker) =
            History::start_recovering(stop.clone(), "42".into(), "service-stream".into(), {
                let root = root.clone();
                move || {
                    open_with_recovery(
                        &root,
                        "service-start".into(),
                        RetentionPolicy::default(),
                        NOW,
                        || Ok("42".into()),
                    )
                }
            })
            .unwrap();
        let read = || {
            history.read(HistoryRead {
                after: None,
                through: None,
                limit: 10,
            })
        };
        let await_page = || {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                match read() {
                    Ok(page) => break page,
                    Err(error) => assert_eq!(error.kind(), io::ErrorKind::WouldBlock),
                }
                assert!(Instant::now() < deadline, "history recovery deadline");
                thread::sleep(Duration::from_millis(5));
            }
        };

        assert_eq!(read().unwrap_err().kind(), io::ErrorKind::WouldBlock);
        fs::remove_file(&quarantine).unwrap();
        let first = await_page();
        assert_eq!(first.range.high_water.0, 1);
        let replacement_id = first.range.journal_id;

        let scratch = root.join("metadata.pending");
        fs::create_dir(&scratch).unwrap();
        assert!(history
            .append_durable(JournalInput {
                boot_id: "42".into(),
                recorded_at_ms: 124,
                startup: true,
                event: HistoryEvent::Gap {
                    gap: Gap {
                        stream_id: "service-stream".into(),
                        reason: "unpublished capture".into(),
                        count: None,
                        first_seq: None,
                        last_seq: None,
                    },
                },
            })
            .is_err());
        assert_eq!(read().unwrap_err().kind(), io::ErrorKind::WouldBlock);
        fs::remove_dir(scratch).unwrap();

        let recovered = await_page();
        assert_eq!(recovered.range.journal_id, replacement_id);
        assert_eq!(recovered.range.high_water.0, 2);
        let markers: Vec<_> = recovered
            .records
            .iter()
            .map(|record| {
                let HistoryEvent::Gap { gap } = &record.event else {
                    panic!("expected history gap")
                };
                (
                    record.cursor.position.0,
                    gap.stream_id.as_str(),
                    gap.reason.as_str(),
                )
            })
            .collect();
        assert_eq!(
            markers,
            [
                (1, replacement_id.as_str(), "history_interrupted"),
                (2, "service-stream", "history_interrupted"),
            ]
        );
        crate::history::finish(Vec::new(), &stop, worker).unwrap();
    }

    #[test]
    fn scratch_cleanup_failure_keeps_the_committed_journal_in_place() {
        let fixture = Fixture::new();
        let root = fixture.root();
        let manifest = fs::read(root.join("metadata.json")).unwrap();
        let scratch = root.join("metadata.pending");
        fs::create_dir(&scratch).unwrap();
        fs::write(scratch.join("blocker"), b"preserve").unwrap();

        let error = fixture.open().err().unwrap();
        assert!(error.raw_os_error().is_some());
        assert_eq!(fs::read(root.join("metadata.json")).unwrap(), manifest);
        assert_eq!(fs::read(scratch.join("blocker")).unwrap(), b"preserve");
        assert_eq!(fs::read_dir(&fixture.0).unwrap().count(), 1);

        fs::remove_dir_all(scratch).unwrap();
        let range = fixture.open().unwrap().range().unwrap();
        assert_eq!(range.journal_id, "previous-journal");
        assert_eq!(range.high_water.0, 1);
    }

    #[test]
    fn published_metadata_receipts_and_committed_record_bytes_can_trigger_replacement() {
        for case in 0..7 {
            let fixture = Fixture::new();
            let metadata = fixture.root().join("metadata.json");
            let segment = fixture.root().join(SEGMENT);
            match case {
                0 => fs::write(metadata, b"{malformed}").unwrap(),
                1 => fs::write(metadata, b"{\"journal_id\":0}").unwrap(),
                2 => {
                    let mut value: serde_json::Value =
                        serde_json::from_slice(&fs::read(&metadata).unwrap()).unwrap();
                    let receipt = serde_json::json!({"source": {"id": "capture", "boot_filetime": 42}, "through": 1, "complete": true});
                    value["imports"] = serde_json::json!([receipt, receipt]);
                    fs::write(metadata, serde_json::to_vec(&value).unwrap()).unwrap();
                }
                3 => {
                    let mut data = fs::read(&segment).unwrap();
                    data[0] = b'!';
                    data.extend_from_slice(b"unpublished tail");
                    fs::write(segment, &data).unwrap();
                    assert_marker(fixture.open().unwrap());
                    assert_eq!(fs::read(fixture.quarantine().join(SEGMENT)).unwrap(), data);
                    continue;
                }
                4 => fs::remove_file(metadata).unwrap(),
                5 | 6 => {
                    let mut value: serde_json::Value =
                        serde_json::from_slice(&fs::read(&metadata).unwrap()).unwrap();
                    if case == 5 {
                        value["process_segments"] = serde_json::json!({"42": {"0": [[10, false]]}});
                        fs::write(fixture.root().join("process-42-0-0-0.proc"), b"short").unwrap();
                    } else {
                        value["graphics_fragments"] = serde_json::json!({"42": [10, false]});
                    }
                    fs::write(metadata, serde_json::to_vec(&value).unwrap()).unwrap();
                }
                _ => unreachable!(),
            }
            assert_marker(fixture.open().unwrap());
        }
    }

    #[test]
    fn occupied_quarantine_preserves_both_directories() {
        let fixture = Fixture::new();
        let root = fixture.root();
        let quarantine = fixture.quarantine();
        fs::write(root.join(SEGMENT), b"short").unwrap();
        fs::create_dir(&quarantine).unwrap();
        fs::write(quarantine.join("notes.txt"), b"prior files").unwrap();

        assert_eq!(
            fixture.open().err().unwrap().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(fs::read(root.join(SEGMENT)).unwrap(), b"short");
        assert_eq!(
            fs::read(quarantine.join("notes.txt")).unwrap(),
            b"prior files"
        );
    }

    #[cfg(unix)]
    #[test]
    fn linked_history_paths_preserve_their_targets() {
        use std::os::unix::fs::symlink;
        let fixture = Fixture::new();
        let root = fixture.root();
        let target = fixture.0.join("real");
        fs::rename(&root, &target).unwrap();
        symlink(&target, &root).unwrap();
        assert_eq!(
            fixture.open().err().unwrap().kind(),
            io::ErrorKind::InvalidInput
        );
        fs::remove_file(&root).unwrap();
        fs::rename(&target, &root).unwrap();
        fs::write(root.join(SEGMENT), b"short").unwrap();
        symlink(&target, fixture.quarantine()).unwrap();
        assert_eq!(
            fixture.open().err().unwrap().kind(),
            io::ErrorKind::InvalidInput
        );
        assert_eq!(fs::read(root.join(SEGMENT)).unwrap(), b"short");
        assert!(fs::symlink_metadata(fixture.quarantine())
            .unwrap()
            .file_type()
            .is_symlink());
    }
}
