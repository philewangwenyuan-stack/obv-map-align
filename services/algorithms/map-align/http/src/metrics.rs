use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Instant;

static WAITING: AtomicU64 = AtomicU64::new(0);
static BUSY: AtomicU64 = AtomicU64::new(0);
static CALLS: AtomicU64 = AtomicU64::new(0);
static MICROS: AtomicU64 = AtomicU64::new(0);
const RESULTS: [&str; 4] = ["accepted", "needs_review", "no_match", "placed"];
const CACHE: [&str; 3] = ["hit", "miss", "off"];
static OUTCOMES: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
static LOOKUPS: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

// Drop also runs on timeout, disconnect and error.
pub struct Guard(Option<Instant>);
pub fn waiting() -> Guard {
    WAITING.fetch_add(1, Relaxed);
    Guard(None)
}
pub fn solving() -> Guard {
    BUSY.fetch_add(1, Relaxed);
    Guard(Some(Instant::now()))
}
impl Drop for Guard {
    fn drop(&mut self) {
        if let Some(start) = self.0 {
            MICROS.fetch_add(start.elapsed().as_micros() as u64, Relaxed);
            CALLS.fetch_add(1, Relaxed);
            BUSY.fetch_sub(1, Relaxed);
        } else {
            WAITING.fetch_sub(1, Relaxed);
        }
    }
}

pub fn record(result: &str, cache: &str) {
    if let Some(i) = RESULTS.iter().position(|&s| s == result) {
        OUTCOMES[i].fetch_add(1, Relaxed);
    }
    if let Some(i) = CACHE.iter().position(|&s| s == cache) {
        LOOKUPS[i].fetch_add(1, Relaxed);
    }
}

pub fn render() -> String {
    let mut output = format!(
        "obv_queue_depth {}\nobv_workers_busy {}\nobv_solver_seconds_count {}\nobv_solver_seconds_sum {}\n",
        WAITING.load(Relaxed), BUSY.load(Relaxed), CALLS.load(Relaxed),
        MICROS.load(Relaxed) as f64 / 1e6
    );
    for (label, count) in RESULTS.iter().zip(&OUTCOMES) {
        output.push_str(&format!("obv_results_total{{result=\"{label}\"}} {}\n", count.load(Relaxed)));
    }
    for (label, count) in CACHE.iter().zip(&LOOKUPS) {
        output.push_str(&format!("obv_cache_total{{state=\"{label}\"}} {}\n", count.load(Relaxed)));
    }
    output
}
