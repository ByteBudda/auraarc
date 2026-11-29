use std::io::{self, Cursor, Read};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use aura_arc::progress::{
    ProgressInfo, ProgressReader, ProgressReporter, ProgressSession, report_progress,
};

#[test]
fn scoped_progress_reporter_keeps_session_on_worker_thread() {
    let events = Arc::new(Mutex::new(Vec::<ProgressInfo>::new()));
    let captured = events.clone();
    let session = ProgressSession::new(Arc::new(move |info| {
        captured.lock().unwrap().push(info.clone());
    }));
    let _scope = session.enter();
    let reporter = ProgressReporter::capture();

    std::thread::spawn(move || {
        reporter.report_partial("archive.aura", "Сохранение архива", None, 7 * 1024 * 1024);
    })
    .join()
    .unwrap();

    let events = events.lock().unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].file, "archive.aura");
    assert_eq!(events[0].stage, "Сохранение архива");
    assert_eq!(events[0].file_size, None);
    assert_eq!(events[0].file_bytes_done, 7 * 1024 * 1024);
    assert!(!events[0].done);
}

#[test]
fn scoped_progress_reader_keeps_session_on_worker_thread() {
    let events = Arc::new(Mutex::new(Vec::<ProgressInfo>::new()));
    let captured = events.clone();
    let session = ProgressSession::new(Arc::new(move |info| {
        captured.lock().unwrap().push(info.clone());
    }));
    let _scope = session.enter();

    const SIZE: usize = 512 * 1024;
    report_progress("data.bin", "Упаковка", Some(SIZE as u64), false);
    let mut reader = ProgressReader::new(
        Cursor::new(vec![0u8; SIZE]),
        "data.bin",
        "Упаковка",
        Some(SIZE as u64),
    );
    std::thread::spawn(move || {
        io::copy(&mut reader, &mut io::sink()).unwrap();
    })
    .join()
    .unwrap();
    report_progress("data.bin", "Упаковка", Some(SIZE as u64), true);

    let events = events.lock().unwrap();
    assert!(
        events.len() >= 3,
        "start, worker partials, and completion expected"
    );
    let partials = events
        .iter()
        .filter(|event| !event.done)
        .collect::<Vec<_>>();
    assert!(partials.iter().any(|event| event.file_bytes_done > 0));
    assert!(partials.iter().all(|event| event.bytes_done == 0));
    let completed = events.last().unwrap();
    assert!(completed.done);
    assert_eq!(completed.bytes_done, SIZE as u64);
    assert_eq!(completed.index, 1);
}

#[test]
fn cancelled_progress_reader_returns_non_retryable_error() {
    let cancelled = Arc::new(AtomicBool::new(true));
    let check_cancelled = cancelled.clone();
    let session = ProgressSession::with_cancel_check(
        Arc::new(|_| {}),
        Some(Arc::new(move || check_cancelled.load(Ordering::SeqCst))),
    );
    let _scope = session.enter();
    let mut reader = ProgressReader::new(Cursor::new(vec![1u8]), "data.bin", "Упаковка", Some(1));
    let mut byte = [0u8; 1];

    let error = reader.read(&mut byte).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::Other);
    assert_eq!(reader.bytes_read(), 0);
}
