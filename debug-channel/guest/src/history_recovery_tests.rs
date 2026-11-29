use super::*;
use crate::journal::RetentionPolicy;
use std::{cell::Cell, fs, path::PathBuf, sync::atomic::AtomicU64};

const WAIT: Duration = Duration::from_secs(5);
const BOOT: &str = "boot";
const STREAM: &str = "service-stream";

thread_local! {
    static FAIL_AFTER_APPEND: Cell<bool> = const { Cell::new(false) };
}

pub(super) fn after_append() -> io::Result<()> {
    if FAIL_AFTER_APPEND.replace(false) {
        Err(io::Error::other("injected error after publication"))
    } else {
        Ok(())
    }
}

struct Directory(PathBuf);

impl Directory {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "venera-history-recovery-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn opened(journal: Journal) -> RecoveryOpen {
    RecoveryOpen {
        journal,
        interruption_recorded: false,
    }
}

fn open(path: &std::path::Path, id: &str) -> io::Result<RecoveryOpen> {
    Journal::open(path, id, RetentionPolicy::default()).map(opened)
}

// Plain gaps have no event identity; journal-level deduplication cannot mask a replay.
fn input(reason: &str) -> JournalInput {
    JournalInput {
        boot_id: BOOT.into(),
        recorded_at_ms: now_ms(),
        startup: true,
        event: HistoryEvent::Gap {
            gap: Gap {
                stream_id: STREAM.into(),
                reason: reason.into(),
                count: None,
                first_seq: None,
                last_seq: None,
            },
        },
    }
}

fn wait_for_history(history: &History, id: &str, high_water: u64) {
    let deadline = Instant::now() + WAIT;
    loop {
        match history.range() {
            Ok(range) if range.high_water.0 >= high_water => {
                assert_eq!(
                    (range.journal_id.as_str(), range.high_water.0),
                    (id, high_water)
                );
                return;
            }
            Err(error) => assert_eq!(error.kind(), io::ErrorKind::WouldBlock),
            Ok(_) => (),
        }
        assert!(Instant::now() < deadline, "history commit deadline");
        thread::sleep(Duration::from_millis(5));
    }
}

fn reasons(history: &History) -> Vec<String> {
    history
        .read(HistoryRead {
            after: None,
            through: None,
            limit: 20,
        })
        .unwrap()
        .records
        .into_iter()
        .map(|record| {
            assert_eq!(record.boot_id, BOOT);
            let HistoryEvent::Gap { gap } = record.event else {
                panic!("expected gap")
            };
            assert_eq!(gap.stream_id, STREAM);
            assert_eq!((gap.count, gap.first_seq, gap.last_seq), (None, None, None));
            gap.reason
        })
        .collect()
}

#[test]
fn published_batches_keep_positions_across_repeated_outages() {
    let directory = Directory::new();
    let path = directory.0.clone();
    let stop = Arc::new(AtomicBool::new(false));
    let ready = Arc::new(AtomicBool::new(false));
    let (in_retry, retry) = mpsc::sync_channel(1);
    let mut initial = true;
    let mut fail_again = true;
    let (history, owner) = History::start_recovering(stop.clone(), BOOT.into(), STREAM.into(), {
        let ready = ready.clone();
        move || {
            if initial {
                initial = false;
                return open(&path, "retained");
            }
            if !ready.load(Ordering::Acquire) {
                let _ = in_retry.try_send(());
                return Err(io::Error::other("storage unavailable"));
            }
            let opened = open(&path, "retained")?;
            if fail_again {
                fail_again = false;
                FAIL_AFTER_APPEND.set(true);
            }
            Ok(opened)
        }
    })
    .unwrap();
    let producer = history.clone();
    let state = Arc::new(Mutex::new(crate::state::State::new(STREAM.into(), true)));
    history
        .forwarding(true, state.clone(), |_| {
            FAIL_AFTER_APPEND.set(true);
            Ok(())
        })
        .unwrap();
    producer.append(input("ambiguous capture")).unwrap();
    retry.recv_timeout(WAIT).unwrap();
    assert_eq!(
        history.range().unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
    assert!(
        !history
            .forwarding(false, state, |_| Ok(()))
            .unwrap()
            .forwarding_enabled
    );
    producer.append(input("queued capture")).unwrap();
    ready.store(true, Ordering::Release);
    wait_for_history(&history, "retained", 2);
    producer
        .append_durable(input("later durable capture"))
        .unwrap();
    assert_eq!(
        history
            .read(HistoryRead {
                after: None,
                through: None,
                limit: 0
            })
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidInput
    );
    assert_eq!(
        reasons(&history),
        [
            "ambiguous capture",
            "queued capture",
            "later durable capture"
        ]
    );
    stop.store(true, Ordering::Release);
    owner.join().unwrap().unwrap();
}

#[test]
fn durable_write_failure_reopens_a_poisoned_handle_and_resumes() {
    let directory = Directory::new();
    let path = directory.0.clone();
    let obstructed = path.join("metadata.pending");
    let stop = Arc::new(AtomicBool::new(false));
    let mut initial = true;
    let (history, owner) = History::start_recovering(stop.clone(), BOOT.into(), STREAM.into(), {
        let obstructed = obstructed.clone();
        move || {
            if initial {
                initial = false;
            } else {
                fs::remove_dir(&obstructed)?;
            }
            open(&path, "durable")
        }
    })
    .unwrap();
    history.append_durable(input("before failure")).unwrap();
    fs::create_dir(&obstructed).unwrap();
    let error = history
        .append_durable(input("unpublished capture"))
        .unwrap_err();
    assert_ne!(error.kind(), io::ErrorKind::WouldBlock);
    wait_for_history(&history, "durable", 2);
    history.append_durable(input("after failure")).unwrap();
    assert_eq!(
        reasons(&history),
        ["before failure", "history_interrupted", "after failure"]
    );
    stop.store(true, Ordering::Release);
    owner.join().unwrap().unwrap();
}

#[test]
fn quarantine_marker_covers_the_active_interruption() {
    let directory = Directory::new();
    let path = directory.0.join("active");
    let quarantine = directory.0.join("quarantine");
    let stop = Arc::new(AtomicBool::new(false));
    let mut initial = true;
    let (history, owner) =
        History::start_recovering(stop.clone(), BOOT.into(), STREAM.into(), move || {
            if initial {
                initial = false;
                return open(&path, "old-history");
            }
            fs::rename(&path, &quarantine)?;
            let mut opened = open(&path, "new-history")?;
            opened
                .journal
                .append_batch(vec![input("history_interrupted")])?;
            opened.interruption_recorded = true;
            Ok(opened)
        })
        .unwrap();
    let state = Arc::new(Mutex::new(crate::state::State::new(STREAM.into(), true)));
    history
        .forwarding(true, state, |_| {
            FAIL_AFTER_APPEND.set(true);
            Ok(())
        })
        .unwrap();
    history.append(input("old capture")).unwrap();
    wait_for_history(&history, "new-history", 1);
    history.append_durable(input("new capture")).unwrap();
    assert_eq!(reasons(&history), ["history_interrupted", "new capture"]);
    stop.store(true, Ordering::Release);
    owner.join().unwrap().unwrap();
}

#[test]
fn shutdown_completes_during_repeated_open_failures() {
    let directory = Directory::new();
    let path = directory.0.clone();
    let stop = Arc::new(AtomicBool::new(false));
    let (in_retry, retry) = mpsc::sync_channel(2);
    let mut initial = true;
    let (history, owner) =
        History::start_recovering(stop.clone(), BOOT.into(), STREAM.into(), move || {
            if initial {
                initial = false;
                return open(&path, "shutdown");
            }
            let _ = in_retry.try_send(());
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "storage unavailable",
            ))
        })
        .unwrap();
    let state = Arc::new(Mutex::new(crate::state::State::new(STREAM.into(), true)));
    history
        .forwarding(true, state, |_| {
            FAIL_AFTER_APPEND.set(true);
            Ok(())
        })
        .unwrap();
    history.append(input("trigger outage")).unwrap();
    retry.recv_timeout(WAIT).unwrap();
    retry.recv_timeout(WAIT).unwrap();
    assert_eq!(
        history.range().unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
    // Fill the buffer while the owner is offline. The next producer can return
    // to its caller even when the service joins producers before stopping history.
    for _ in 0..2048 {
        history.append(input("queued capture")).unwrap();
    }
    assert_eq!(
        history
            .append(input("capture over capacity"))
            .unwrap_err()
            .kind(),
        io::ErrorKind::WouldBlock
    );
    let (finished, result) = mpsc::sync_channel(1);
    let shutdown = thread::spawn(move || finished.send(finish(Vec::new(), &stop, owner)).unwrap());
    let error = result
        .recv_timeout(Duration::from_secs(1))
        .unwrap()
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    shutdown.join().unwrap();
}

#[test]
fn capture_overflow_survives_batch_reconciliation() {
    for published in [true, false] {
        let directory = Directory::new();
        let path = directory.0.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let (opening, retry) = mpsc::channel();
        let (resume, gate) = mpsc::channel();
        let mut attempt = 0;
        let (history, owner) =
            History::start_recovering(stop.clone(), BOOT.into(), STREAM.into(), move || {
                attempt += 1;
                if attempt == 2 {
                    opening.send(()).unwrap();
                    gate.recv_timeout(WAIT).unwrap();
                    return Err(io::Error::other("storage unavailable"));
                }
                if attempt == 3 {
                    // Exercise a second interruption after the next journal publication.
                    FAIL_AFTER_APPEND.set(true);
                }
                open(&path, "retained")
            })
            .unwrap();
        let obstruction = directory.0.join("metadata.pending");
        if published {
            let state = Arc::new(Mutex::new(crate::state::State::new(STREAM.into(), true)));
            history
                .forwarding(true, state, |_| {
                    FAIL_AFTER_APPEND.set(true);
                    Ok(())
                })
                .unwrap();
        } else {
            fs::create_dir(&obstruction).unwrap();
        }
        history.append(input("trigger")).unwrap();
        retry.recv_timeout(WAIT).unwrap();
        for n in 0..2048 {
            history.append(input(&n.to_string())).unwrap();
        }
        assert_eq!(
            history.append(input("overflow")).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        if !published {
            fs::remove_dir(obstruction).unwrap();
        }
        resume.send(()).unwrap();
        let deadline = Instant::now() + WAIT;
        while history.range().map_or(true, |r| r.high_water.0 < 2049) {
            assert!(Instant::now() < deadline, "queue drain deadline");
            thread::sleep(OWNER_POLL);
        }
        stop.store(true, Ordering::Release);
        owner.join().unwrap().unwrap();
        let journal = open(&directory.0, "retained").unwrap().journal;
        assert_eq!(journal.range().unwrap().high_water.0, 2050);
        let mut after = None;
        let mut expected = ["trigger".into(), "history_interrupted".into()]
            .into_iter()
            .chain((0..2048).map(|n| n.to_string()))
            .enumerate();
        loop {
            let page = journal
                .read(
                    HistoryRead {
                        after,
                        through: None,
                        limit: 256,
                    },
                    HISTORY_PAGE_BYTES,
                )
                .unwrap();
            if page.records.is_empty() {
                break;
            }
            for record in page.records {
                let (index, reason) = expected.next().unwrap();
                let HistoryEvent::Gap { gap } = record.event else {
                    panic!("expected gap")
                };
                assert_eq!(
                    (record.cursor.position.0, gap.reason),
                    (index as u64 + 1, reason)
                );
            }
            after = Some(page.next);
        }
        assert!(expected.next().is_none());
    }
}
