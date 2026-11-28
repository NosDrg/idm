use std::time::Duration;

#[derive(Debug, Clone, Copy)]
pub struct RetryPolicy {
    pub max_retries: u32,
    pub base_delay_ms: u64,
    pub max_delay_ms: u64,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            max_retries: 5,
            base_delay_ms: 500,
            max_delay_ms: 30_000,
        }
    }
}

impl RetryPolicy {
    pub fn backoff_duration(&self, attempt: u32) -> Duration {
        let shift = attempt.min(16);
        let mult = 1u64 << shift;
        let delay = self.base_delay_ms.saturating_mul(mult).min(self.max_delay_ms);
        Duration::from_millis(delay)
    }
}
