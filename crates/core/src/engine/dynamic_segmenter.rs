use crate::models::SegmentState;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

pub const MIN_SPLIT_SIZE_BYTES: u64 = 512 * 1024;
pub const MIN_STEAL_REMAINING_BYTES: u64 = 1024 * 1024;
const SMALL_FILE_THRESHOLD: u64 = 2 * 1024 * 1024;
const MEDIUM_FILE_THRESHOLD: u64 = 10 * 1024 * 1024;

#[derive(Clone)]
pub struct ActiveSegmentSlot {
    pub id: u8,
    pub start_byte: u64,
    pub end_byte: Arc<AtomicU64>,
    pub downloaded_bytes: Arc<AtomicU64>,
}

impl ActiveSegmentSlot {
    pub fn from_state(state: &SegmentState) -> Self {
        Self {
            id: state.id,
            start_byte: state.start_byte,
            end_byte: Arc::new(AtomicU64::new(state.end_byte)),
            downloaded_bytes: Arc::new(AtomicU64::new(state.downloaded_bytes)),
        }
    }

    pub fn to_state(&self) -> SegmentState {
        let end = self.end_byte.load(Ordering::Relaxed);
        let dl = self.downloaded_bytes.load(Ordering::Relaxed);
        let span = if end >= self.start_byte {
            end - self.start_byte + 1
        } else {
            0
        };
        SegmentState {
            id: self.id,
            start_byte: self.start_byte,
            end_byte: end,
            downloaded_bytes: dl.min(span),
            completed: span > 0 && dl >= span,
        }
    }
}

pub struct DynamicSegmenter {
    pub max_segments: u8,
}

impl DynamicSegmenter {
    pub fn new(max_segments: u8) -> Self {
        Self {
            max_segments: max_segments.clamp(1, 32),
        }
    }

    pub fn smart_connection_cap(&self, total_bytes: u64) -> u8 {
        let tier_cap = if total_bytes < SMALL_FILE_THRESHOLD {
            1
        } else if total_bytes <= MEDIUM_FILE_THRESHOLD {
            4
        } else {
            self.max_segments
        };
        let by_min_chunk = (total_bytes / MIN_SPLIT_SIZE_BYTES).max(1);
        tier_cap.min(self.max_segments).min(by_min_chunk as u8).max(1)
    }

    pub fn initial_plan(&self, total_bytes: u64) -> Vec<SegmentState> {
        if total_bytes == 0 {
            return Vec::new();
        }
        let count = self.smart_connection_cap(total_bytes);
        let chunk = total_bytes / (count as u64);
        let mut segments = Vec::with_capacity(count as usize);

        for i in 0..count {
            let start = (i as u64) * chunk;
            let end = if i == count - 1 {
                total_bytes - 1
            } else {
                (start + chunk) - 1
            };
            segments.push(SegmentState {
                id: i,
                start_byte: start,
                end_byte: end,
                downloaded_bytes: 0,
                completed: false,
            });
        }
        segments
    }

    pub fn try_steal_work(&self, slots: &[ActiveSegmentSlot], new_id: u8) -> Option<SegmentState> {
        let mut target_idx = None;
        let mut max_rem = 0u64;

        for (idx, slot) in slots.iter().enumerate() {
            let dl = slot.downloaded_bytes.load(Ordering::Relaxed);
            let cur = slot.start_byte.saturating_add(dl);
            let end = slot.end_byte.load(Ordering::Relaxed);
            if end > cur {
                let rem = end - cur + 1;
                if rem > max_rem {
                    max_rem = rem;
                    target_idx = Some(idx);
                }
            }
        }

        let victim = &slots[target_idx?];
        if max_rem < MIN_STEAL_REMAINING_BYTES {
            return None;
        }

        loop {
            let old_end = victim.end_byte.load(Ordering::Acquire);
            let dl = victim.downloaded_bytes.load(Ordering::Relaxed);
            let cur = victim.start_byte.saturating_add(dl);
            if old_end <= cur || (old_end - cur + 1) < MIN_STEAL_REMAINING_BYTES {
                return None;
            }
            let mid = cur + (old_end - cur) / 2;
            if victim
                .end_byte
                .compare_exchange(old_end, mid, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                return Some(SegmentState {
                    id: new_id,
                    start_byte: mid + 1,
                    end_byte: old_end,
                    downloaded_bytes: 0,
                    completed: false,
                });
            }
        }
    }
}
