use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub struct SpeedLimiter {
    pub rate_bps: AtomicU64,
    pub available_tokens: AtomicU64,
    pub last_refill_ms: AtomicU64,
}

impl SpeedLimiter {
    pub fn new(rate_bps: Option<u64>) -> Self {
        let rate = rate_bps.unwrap_or(0);
        Self {
            rate_bps: AtomicU64::new(rate),
            available_tokens: AtomicU64::new(rate),
            last_refill_ms: AtomicU64::new(now_ms()),
        }
    }

    pub fn set_rate(&self, rate_bps: Option<u64>) {
        let rate = rate_bps.unwrap_or(0);
        self.rate_bps.store(rate, Ordering::Relaxed);
        self.available_tokens.store(rate, Ordering::Relaxed);
        self.last_refill_ms.store(now_ms(), Ordering::Relaxed);
    }

    pub async fn acquire(&self, bytes: usize) {
        let needed = bytes as u64;
        if needed == 0 {
            return;
        }
        loop {
            let rate = self.rate_bps.load(Ordering::Relaxed);
            if rate == 0 {
                return;
            }
            self.refill(rate);
            let req = needed.min(rate);
            let current = self.available_tokens.load(Ordering::Relaxed);
            if current >= req {
                if self
                    .available_tokens
                    .compare_exchange_weak(current, current - req, Ordering::Relaxed, Ordering::Relaxed)
                    .is_ok()
                {
                    return;
                }
            } else {
                let deficit = req.saturating_sub(current);
                let wait_ms = ((deficit.saturating_mul(1000)) / rate).clamp(5, 250);
                tokio::time::sleep(Duration::from_millis(wait_ms)).await;
            }
        }
    }

    fn refill(&self, rate: u64) {
        let now = now_ms();
        let last = self.last_refill_ms.load(Ordering::Relaxed);
        let elapsed = now.saturating_sub(last);
        if elapsed < 10 {
            return;
        }
        if self
            .last_refill_ms
            .compare_exchange(last, now, Ordering::Relaxed, Ordering::Relaxed)
            .is_ok()
        {
            let added = (rate.saturating_mul(elapsed)) / 1000;
            let prev = self.available_tokens.load(Ordering::Relaxed);
            let next = prev.saturating_add(added).min(rate);
            self.available_tokens.store(next, Ordering::Relaxed);
        }
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}
