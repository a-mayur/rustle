//! Token-bucket speed limiter shared by any number of connections.
//! The rate can change while downloads run.

use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Longest single sleep, so a changed limit reaches waiting connections quickly.
const MAX_SLEEP: f64 = 0.5;

#[derive(Debug)]
struct Bucket {
    /// Bytes per second; `None` means unlimited.
    rate: Option<f64>,
    /// Available tokens. Negative while connections are over the limit.
    tokens: f64,
    refilled: Instant,
}

#[derive(Debug)]
pub struct RateLimiter(Mutex<Bucket>);

impl RateLimiter {
    pub fn new(bytes_per_sec: Option<u64>) -> Self {
        let l = RateLimiter(Mutex::new(Bucket {
            rate: None,
            tokens: 0.0,
            refilled: Instant::now(),
        }));
        l.set(bytes_per_sec);
        l
    }

    /// Change the limit. Panics on `Some(0)`: callers validate user input.
    pub fn set(&self, bytes_per_sec: Option<u64>) {
        assert!(bytes_per_sec != Some(0), "speed limit must be above 0");
        let mut b = self.0.lock().unwrap();
        b.rate = bytes_per_sec.map(|r| r as f64);
        b.tokens = b.rate.unwrap_or(0.0);
        b.refilled = Instant::now();
    }

    /// Account for `n` bytes, then wait until the traffic up to and including them fits the limit.
    pub async fn take(&self, n: usize) {
        let Some(mut debt) = self.charge(n as f64) else {
            return;
        };
        // Each caller waits off its own debt, so connections resume one after another
        // instead of all at once.
        while debt > 0.0 {
            let Some(rate) = self.0.lock().unwrap().rate else {
                return;
            };
            let wait = (debt / rate).min(MAX_SLEEP);
            tokio::time::sleep(Duration::from_secs_f64(wait)).await;
            debt -= wait * rate;
        }
    }

    /// Take `bytes` from the bucket. Returns the bytes over the limit, or `None` when unlimited.
    fn charge(&self, bytes: f64) -> Option<f64> {
        let mut b = self.0.lock().unwrap();
        let rate = b.rate?;
        let now = Instant::now();
        // Burst capped at one second of traffic.
        b.tokens = (b.tokens + now.duration_since(b.refilled).as_secs_f64() * rate).min(rate);
        b.refilled = now;
        b.tokens -= bytes;
        Some((-b.tokens).max(0.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn enforces_rate() {
        let l = RateLimiter::new(Some(1_000_000));
        let start = Instant::now();
        // First 1 MB is the burst; the next 1 MB must take about 1 s.
        for _ in 0..20 {
            l.take(100_000).await;
        }
        let t = start.elapsed().as_secs_f64();
        assert!((0.9..1.5).contains(&t), "took {t}s");
    }

    #[tokio::test]
    async fn removing_the_limit_releases_waiters() {
        let l = std::sync::Arc::new(RateLimiter::new(Some(1)));
        let l2 = l.clone();
        let waiting = tokio::spawn(async move { l2.take(1_000_000).await });
        tokio::time::sleep(Duration::from_millis(50)).await;
        l.set(None);
        tokio::time::timeout(Duration::from_secs(2), waiting)
            .await
            .expect("still waiting after the limit was removed")
            .unwrap();
    }
}
