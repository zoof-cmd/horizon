//! Process-wide device resource signals. Callbacks only publish atomics; cache owners do the work.
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

static PENDING_PRESSURE: AtomicU32 = AtomicU32::new(0);
static TRIM_GENERATION: AtomicU64 = AtomicU64::new(0);
static MEMORY_CLASS_MIB: AtomicU32 = AtomicU32::new(0);
static THERMAL_STATUS: AtomicU32 = AtomicU32::new(0);

/// Android memory class, zero when unavailable.
pub fn set_memory_class_mib(mib: u32) {
    MEMORY_CLASS_MIB.store(mib, Ordering::Relaxed);
}

pub fn memory_class_mib() -> Option<u64> {
    match MEMORY_CLASS_MIB.load(Ordering::Relaxed) {
        0 => None,
        n => Some(u64::from(n)),
    }
}

/// Preserve the strongest callback until the next frame consumes it.
pub fn notify_pressure(level: u32) {
    PENDING_PRESSURE.fetch_max(level.max(1), Ordering::Relaxed);
}

/// Called by the game thread once per frame, not by the Android UI thread.
pub fn take_pressure() -> u32 {
    let pressure = PENDING_PRESSURE.swap(0, Ordering::Relaxed);
    if pressure != 0 {
        TRIM_GENERATION.fetch_add(1, Ordering::Relaxed);
    }
    pressure
}

/// Cache owners compare this against their own last observed generation.
pub fn trim_generation() -> u64 {
    TRIM_GENERATION.load(Ordering::Relaxed)
}

pub fn set_thermal_status(status: u32) {
    THERMAL_STATUS.store(status, Ordering::Relaxed);
}

pub fn thermal_status() -> u32 {
    THERMAL_STATUS.load(Ordering::Relaxed)
}

/// A severe report applies immediately; cooling must remain at most LIGHT for 30 seconds.
#[derive(Default)]
pub struct ThermalHysteresis {
    limited: bool,
    cool_since: Option<u64>,
}

impl ThermalHysteresis {
    pub fn update(&mut self, enabled: bool, status: u32, now_ms: u64) -> bool {
        if !enabled {
            self.limited = false;
            self.cool_since = None;
        } else if status >= 3 {
            self.limited = true;
            self.cool_since = None;
        } else if self.limited && status <= 1 {
            let start = *self.cool_since.get_or_insert(now_ms);
            if now_ms.saturating_sub(start) >= 30_000 {
                self.limited = false;
                self.cool_since = None;
            }
        } else {
            self.cool_since = None;
        }
        self.limited
    }
}

pub fn thermal_frame_limit(enabled: bool, limit: i32) -> i32 {
    use std::sync::{Mutex, OnceLock};
    use std::time::Instant;
    static START: OnceLock<Instant> = OnceLock::new();
    static STATE: Mutex<ThermalHysteresis> = Mutex::new(ThermalHysteresis {
        limited: false,
        cool_since: None,
    });
    let now = START.get_or_init(Instant::now).elapsed().as_millis() as u64;
    let limited = STATE.lock().unwrap().update(enabled, thermal_status(), now);
    if limited { limit.min(30) } else { limit }
}

/// Ask supported system allocators to release free pages, without touching live allocations.
pub fn release_free_memory() {
    #[cfg(target_os = "android")]
    {
        unsafe extern "C" {
            fn mallopt(option: i32, value: i32) -> i32;
        }
        // Android bionic's M_PURGE. Failure is harmless on allocators that do not support it.
        unsafe {
            mallopt(-101, 0);
        }
    }
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        unsafe extern "C" {
            fn malloc_trim(pad: usize) -> i32;
        }
        unsafe {
            malloc_trim(0);
        }
    }
}

/// A per-cache estimate, not a process RSS limit. Unknown memory preserves the old limit.
pub fn cache_budget(total_bytes: Option<u64>, class_mib: Option<u64>, max: usize) -> usize {
    let total_budget = total_bytes.map(|n| n / 64);
    let class_budget = class_mib.map(|n| n.saturating_mul(1024 * 1024) / 8);
    total_budget
        .into_iter()
        .chain(class_budget)
        .min()
        .map_or(max, |n| n.min(max as u64) as usize)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn budgets_use_the_more_restrictive_known_limit() {
        let max = 64 << 20;
        assert_eq!(cache_budget(None, None, max), max);
        assert_eq!(cache_budget(Some(16 << 30), None, max), max);
        assert_eq!(cache_budget(Some(2 << 30), None, max), 32 << 20);
        assert_eq!(cache_budget(Some(8 << 30), Some(128), max), 16 << 20);
        assert_eq!(cache_budget(None, Some(u64::MAX), max), max);
    }

    #[test]
    fn strongest_pressure_is_delivered_once_per_frame() {
        let generation = trim_generation();
        notify_pressure(40);
        notify_pressure(10);
        assert_eq!(take_pressure(), 40);
        assert_eq!(trim_generation(), generation + 1);
        assert_eq!(take_pressure(), 0);
        assert_eq!(trim_generation(), generation + 1);
    }

    #[test]
    fn thermal_hysteresis_requires_continuous_cooling_and_is_opt_in() {
        let mut h = ThermalHysteresis::default();
        assert!(!h.update(false, 5, 0));
        assert!(h.update(true, 3, 1));
        assert!(h.update(true, 1, 100));
        assert!(h.update(true, 2, 20_000));
        assert!(h.update(true, 1, 21_000));
        assert!(h.update(true, 1, 50_999));
        assert!(!h.update(true, 1, 51_000));
        assert!(h.update(true, 4, 51_001));
        assert!(!h.update(false, 4, 51_002));
    }
}
