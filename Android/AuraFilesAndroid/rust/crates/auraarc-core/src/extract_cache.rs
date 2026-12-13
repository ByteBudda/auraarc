//! Byte-bounded FIFO cache used by on-demand `.aura` extraction.
//!
//! Call `reserve_for` with the chunk's indexed decoded size before reading it.
//! This evicts old entries before allocating the incoming decoded buffer, so
//! retained cache bytes plus one normal chunk stay within the configured cap.

use std::collections::{HashMap, VecDeque};

pub(crate) struct FifoChunkCache<T> {
    cap_bytes: usize,
    bytes: usize,
    entries: HashMap<usize, (T, usize)>,
    fifo: VecDeque<usize>,
}

impl<T> FifoChunkCache<T> {
    pub(crate) fn new(cap_bytes: usize) -> Self {
        Self {
            cap_bytes,
            bytes: 0,
            entries: HashMap::new(),
            fifo: VecDeque::new(),
        }
    }

    pub(crate) fn get(&self, chunk_id: usize) -> Option<&T> {
        self.entries.get(&chunk_id).map(|(value, _)| value)
    }

    /// Evict FIFO entries until `incoming_bytes` can fit. If a single chunk is
    /// larger than the cap, the cache is emptied and that one chunk is allowed.
    pub(crate) fn reserve_for(&mut self, incoming_bytes: usize) {
        while self.bytes.saturating_add(incoming_bytes) > self.cap_bytes {
            let Some(oldest) = self.fifo.pop_front() else {
                break;
            };
            if let Some((_, old_bytes)) = self.entries.remove(&oldest) {
                self.bytes = self.bytes.saturating_sub(old_bytes);
            }
        }
    }

    pub(crate) fn insert(&mut self, chunk_id: usize, value: T, decoded_bytes: usize) {
        if self.entries.contains_key(&chunk_id) {
            return;
        }
        self.bytes = self.bytes.saturating_add(decoded_bytes);
        self.entries.insert(chunk_id, (value, decoded_bytes));
        self.fifo.push_back(chunk_id);
    }

    #[cfg(test)]
    fn retained_bytes(&self) -> usize {
        self.bytes
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.entries.len()
    }
}

#[cfg(test)]
mod tests {
    use super::FifoChunkCache;

    #[test]
    fn reserves_capacity_by_evicting_oldest_before_insert() {
        let mut cache = FifoChunkCache::new(10);

        cache.reserve_for(6);
        cache.insert(1, vec![1; 6], 6);
        cache.reserve_for(4);
        cache.insert(2, vec![2; 4], 4);
        assert_eq!(cache.retained_bytes(), 10);

        cache.reserve_for(5);
        assert!(cache.get(1).is_none(), "FIFO must evict the oldest chunk");
        assert_eq!(cache.get(2).unwrap(), &vec![2; 4]);
        cache.insert(3, vec![3; 5], 5);
        assert_eq!(cache.retained_bytes(), 9);
        assert_eq!(cache.len(), 2);
    }

    #[test]
    fn a_single_oversize_chunk_is_kept_alone_then_evicted() {
        let mut cache = FifoChunkCache::new(10);

        cache.reserve_for(6);
        cache.insert(1, vec![1; 6], 6);
        cache.reserve_for(12);
        assert_eq!(cache.retained_bytes(), 0);
        cache.insert(2, vec![2; 12], 12);
        assert_eq!(cache.retained_bytes(), 12);
        assert_eq!(cache.len(), 1);

        cache.reserve_for(1);
        assert!(cache.get(2).is_none());
        cache.insert(3, vec![3; 1], 1);
        assert_eq!(cache.retained_bytes(), 1);
        assert_eq!(cache.get(3).unwrap(), &vec![3; 1]);
    }
}
