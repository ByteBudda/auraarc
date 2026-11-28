//! Bounded, in-order consumption of parallel chunk decode results.
//!
//! Kept independent of archive codecs so the backpressure/reordering logic can
//! be tested directly even when unrelated codec dependencies are unavailable.

use std::collections::HashMap;
use std::sync::mpsc::{Receiver, SyncSender};

/// Token held for the complete lifetime of a decoded chunk (worker, result
/// channel, reorder buffer, or current writer chunk). Dropping it returns one
/// slot to the extraction window, so channel draining cannot bypass backpressure.
pub(crate) struct ExtractChunkPermit {
    release: SyncSender<()>,
}

impl ExtractChunkPermit {
    pub(crate) fn new(release: SyncSender<()>) -> Self {
        Self { release }
    }
}

impl Drop for ExtractChunkPermit {
    fn drop(&mut self) {
        let _ = self.release.send(());
    }
}

/// Reorders decoded chunks and releases skipped results while retaining only
/// the current chunk and a permit-bounded set of future chunks.
pub(crate) struct OrderedExtractChunks<'a, T> {
    used_chunks: &'a [usize],
    rx: Receiver<(usize, Result<(T, ExtractChunkPermit), String>)>,
    ready: HashMap<usize, (T, ExtractChunkPermit)>,
    current: Option<(usize, (T, ExtractChunkPermit))>,
    next_needed_pos: usize,
}

impl<'a, T> OrderedExtractChunks<'a, T> {
    pub(crate) fn new(
        used_chunks: &'a [usize],
        rx: Receiver<(usize, Result<(T, ExtractChunkPermit), String>)>,
    ) -> Self {
        Self {
            used_chunks,
            rx,
            ready: HashMap::new(),
            current: None,
            next_needed_pos: 0,
        }
    }

    /// Return the decoded payload for `want`, blocking for worker results as
    /// needed. `used_chunks` is sorted and unique; its positions, not numeric
    /// adjacency of chunk IDs, define progress (append may leave sparse IDs).
    pub(crate) fn get(&mut self, want: usize) -> Result<&T, String> {
        if self.current.as_ref().map_or(false, |(ci, _)| *ci < want) {
            self.current = None;
        }
        while self.current.as_ref().map_or(true, |(ci, _)| *ci < want) {
            let buffered = self
                .used_chunks
                .get(self.next_needed_pos)
                .and_then(|&expected| self.ready.remove(&expected).map(|data| (expected, data)));
            let (got, data) = if let Some(result) = buffered {
                result
            } else {
                match self.rx.recv() {
                    Ok((_, Err(e))) => return Err(e),
                    Ok((got, Ok(data))) => (got, data),
                    Err(_) => return Err("Поток распаковки прерван".into()),
                }
            };
            let got_pos = self
                .used_chunks
                .binary_search(&got)
                .map_err(|_| "Поток распаковки вернул неизвестный чанк".to_string())?;
            if got == want {
                self.current = Some((got, data));
                self.next_needed_pos = self.next_needed_pos.max(got_pos + 1);
                let used_chunks = self.used_chunks;
                let next_needed_pos = self.next_needed_pos;
                // The target jump makes earlier buffered payloads obsolete;
                // dropping them returns their permits immediately.
                self.ready.retain(|ci, _| {
                    used_chunks
                        .binary_search(ci)
                        .map_or(false, |pos| pos >= next_needed_pos)
                });
            } else if got_pos < self.next_needed_pos {
                // Stale duplicate: dropping the payload releases its permit.
                drop(data);
            } else if got_pos == self.next_needed_pos {
                // An intervening chunk is not needed by this file/reference.
                self.next_needed_pos += 1;
                drop(data);
            } else {
                // Future chunk: retain its permit with the payload. The
                // producer's window bounds the number of such entries.
                self.ready.insert(got, data);
            }
        }
        if self.current.as_ref().map_or(true, |(ci, _)| *ci != want) {
            return Err("Повреждённый индекс .aura (чанк не получен)".into());
        }
        Ok(&self.current.as_ref().expect("проверен текущий чанк").1 .0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc, Arc, Mutex,
    };
    use std::thread;
    use std::time::Duration;

    #[test]
    fn live_chunks_never_exceed_the_window() {
        const WINDOW: usize = 2;
        let (permit_tx, permit_rx) = mpsc::sync_channel::<()>(WINDOW);
        for _ in 0..WINDOW {
            permit_tx.send(()).unwrap();
        }
        let permit_rx = Arc::new(Mutex::new(permit_rx));
        let (result_tx, result_rx) = mpsc::channel();

        thread::scope(|scope| {
            for id in 0..4 {
                let permit_rx = permit_rx.clone();
                let permit_tx = permit_tx.clone();
                let result_tx = result_tx.clone();
                scope.spawn(move || {
                    if permit_rx.lock().unwrap().recv().is_err() {
                        return;
                    }
                    let permit = ExtractChunkPermit::new(permit_tx);
                    result_tx.send((id, permit)).unwrap();
                });
            }
            drop(result_tx);

            let first = result_rx.recv().unwrap();
            let second = result_rx.recv().unwrap();
            assert!(matches!(
                result_rx.recv_timeout(Duration::from_millis(25)),
                Err(mpsc::RecvTimeoutError::Timeout)
            ));

            drop(first);
            let third = result_rx.recv_timeout(Duration::from_secs(5)).unwrap();
            drop(second);
            let fourth = result_rx.recv_timeout(Duration::from_secs(5)).unwrap();
            drop((third, fourth));
        });
    }

    #[test]
    fn delayed_first_chunk_and_sparse_ids_make_progress() {
        const WINDOW: usize = 2;
        let ids = Arc::new(vec![2usize, 7, 12, 29]);
        let (permit_tx, permit_rx) = mpsc::sync_channel::<()>(WINDOW);
        for _ in 0..WINDOW {
            permit_tx.send(()).unwrap();
        }
        let permit_rx = Arc::new(Mutex::new(permit_rx));
        let next = Arc::new(AtomicUsize::new(0));
        let (result_tx, result_rx) = mpsc::sync_channel(WINDOW);
        let (done_tx, done_rx) = mpsc::channel();

        thread::scope(|scope| {
            for _ in 0..WINDOW {
                let ids = ids.clone();
                let next = next.clone();
                let permit_rx = permit_rx.clone();
                let permit_tx = permit_tx.clone();
                let result_tx = result_tx.clone();
                scope.spawn(move || loop {
                    if permit_rx
                        .lock()
                        .unwrap()
                        .recv_timeout(Duration::from_secs(5))
                        .is_err()
                    {
                        break;
                    }
                    let permit = ExtractChunkPermit::new(permit_tx.clone());
                    let pos = next.fetch_add(1, Ordering::SeqCst);
                    let Some(&chunk_id) = ids.get(pos) else {
                        drop(permit);
                        break;
                    };
                    // Force a later chunk to finish before the first expected
                    // chunk, reproducing the reorder-buffer pressure case.
                    if pos == 0 {
                        thread::sleep(Duration::from_millis(40));
                    }
                    if result_tx
                        .send((chunk_id, Ok((vec![chunk_id as u8], permit))))
                        .is_err()
                    {
                        break;
                    }
                });
            }
            drop(result_tx);

            scope.spawn(move || {
                let mut ordered = OrderedExtractChunks::new(ids.as_slice(), result_rx);
                let result = ordered.get(12).map(|payload| payload.clone());
                let _ = done_tx.send(result);
            });

            let payload = done_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("задержанный первый чанк не должен блокировать распаковку");
            assert_eq!(payload.unwrap(), vec![12]);
        });
    }
}
