//! Automatic pool sizes. Secondary CPU workers share a soft budget; the chunk
//! jobs pool keeps its own sizing and explicit user overrides still take priority.
//!
//! Blocking network and audio threads, save compression, LAN chunk encoding,
//! and far decoration remain outside this budget: their independently owned
//! queues need a worker or have independent overrides. Driver and third-party
//! threads are outside our control too. This is not an active-thread limit.

use std::sync::OnceLock;

/// One of the long-lived pools the client starts at launch or when a world opens.
#[derive(Clone, Copy, Debug)]
pub enum Pool {
    /// Chunk generation, light and meshing (`crate::jobs`).
    Jobs,
    /// The helper threads of the parallel tick.
    TickHelper,
    /// The workers that decode the chunks a server sends.
    ChunkDecoder,
    /// Save compression.
    SaveCompression,
    /// The network threads of a LAN host.
    Net,
    /// The LAN warm-up threads that encode chunks for guests.
    ChunkEncode,
}

/// CPU workers in the secondary budget. `lod_sampling` includes the always
/// present far-terrain coordinator; `particles` counts helpers, not the caller.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Secondary {
    pub lod_sampling: usize,
    pub lod_meshing: usize,
    pub tick_helpers: usize,
    pub chunk_decoders: usize,
    pub particles: usize,
}

/// Keep the original sizes on machines with at least eight cores, unless Battery
/// Mode is on. Otherwise divide a soft budget, with LOD and tick work first.
/// Zero sampling helpers, decoders and particle helpers have existing serial
/// fallbacks. The coordinator, mesher and tick pool retain one worker each,
/// even where the budget is smaller than those three minima.
pub fn secondary(battery: bool, cores: usize) -> Secondary {
    let cores = cores.max(1);
    let old_sampling = if cores >= 8 {
        (cores.saturating_mul(2) / 3).min(8)
    } else {
        (cores / 4).clamp(1, 3)
    };
    let old_mesh = cores.saturating_sub(old_sampling + 1).clamp(1, 16);
    let mut limits = [
        1 + old_sampling,
        old_mesh,
        cores.clamp(1, 8).saturating_sub(1).max(1),
        cores.clamp(1, 4),
        (cores / 2).clamp(1, 4).saturating_sub(1),
    ];
    if battery {
        limits[0] = 1 + old_sampling.div_ceil(2);
        for limit in &mut limits[1..] {
            *limit = limit.div_ceil(2);
        }
    }
    let mut sizes = if cores >= 8 && !battery {
        limits
    } else {
        [1, 1, 1, 0, 0]
    };
    let budget = cores.max(3);
    while sizes.iter().sum::<usize>() < budget {
        let mut advanced = false;
        for index in [0, 1, 2, 3, 4] {
            if sizes.iter().sum::<usize>() >= budget {
                break;
            }
            if sizes[index] < limits[index] {
                sizes[index] += 1;
                advanced = true;
            }
        }
        if !advanced {
            break;
        }
    }
    Secondary {
        lod_sampling: sizes[0],
        lod_meshing: sizes[1],
        tick_helpers: sizes[2],
        chunk_decoders: sizes[3],
        particles: sizes[4],
    }
}

/// The automatic size `pool` takes on a machine of `cores` cores; under Battery
/// Mode half of it, rounded up, and a pool that takes none (a single core's
/// warm-up threads) still takes none.
pub fn sizing(battery: bool, cores: usize, pool: Pool) -> usize {
    let auto = match pool {
        Pool::Jobs => cores.saturating_sub(1).max(1),
        Pool::TickHelper => return secondary(battery, cores).tick_helpers,
        Pool::ChunkDecoder => return secondary(battery, cores).chunk_decoders,
        Pool::SaveCompression => cores.div_ceil(2).max(1),
        Pool::Net => cores.div_ceil(2),
        Pool::ChunkEncode => cores.saturating_sub(1),
    };
    if battery { auto.div_ceil(2) } else { auto }
}

/// Battery Mode as the pools were sized with it: the first answer fixes it, since
/// the pools start once and a later call changes nothing they already took.
pub fn set_battery(battery: bool) {
    let _ = BATTERY.set(battery);
}

/// Battery Mode's answer for this process: the one [`set_battery`] fixed, and false
/// before anything fixed it (a process that starts no client pool, or a test).
pub fn battery() -> bool {
    BATTERY.get().copied().unwrap_or(false)
}

static BATTERY: OnceLock<bool> = OnceLock::new();

/// [`sizing`] with this process's cores and `battery` as the caller knows it.
pub fn for_pool_with(battery: bool, pool: Pool) -> usize {
    let cores = match pool {
        Pool::Jobs => crate::usable_cores(),
        _ => crate::worker_count(),
    };
    sizing(battery, cores, pool)
}

/// [`for_pool_with`] under this process's Battery Mode ([`battery`]).
pub fn for_pool(pool: Pool) -> usize {
    for_pool_with(battery(), pool)
}

#[cfg(test)]
mod tests {
    use super::{Pool, battery, set_battery, sizing};

    #[test]
    fn secondary_budget_table() {
        let table = [
            (1, [1, 1, 1, 0, 0], [1, 1, 1, 0, 0]),
            (2, [1, 1, 1, 0, 0], [1, 1, 1, 0, 0]),
            (4, [2, 1, 1, 0, 0], [2, 1, 1, 0, 0]),
            (6, [2, 2, 2, 0, 0], [2, 2, 2, 0, 0]),
            (8, [6, 2, 7, 4, 3], [3, 1, 2, 1, 1]),
            (12, [9, 3, 7, 4, 3], [3, 2, 3, 2, 2]),
            (16, [9, 7, 7, 4, 3], [4, 4, 4, 2, 2]),
            (32, [9, 16, 7, 4, 3], [5, 8, 4, 2, 2]),
        ];
        for (cores, normal_expected, battery_expected) in table {
            for battery in [false, true] {
                let s = super::secondary(battery, cores);
                let actual = [
                    s.lod_sampling,
                    s.lod_meshing,
                    s.tick_helpers,
                    s.chunk_decoders,
                    s.particles,
                ];
                assert_eq!(
                    actual,
                    if battery {
                        battery_expected
                    } else {
                        normal_expected
                    }
                );
                let sum = s.lod_sampling
                    + s.lod_meshing
                    + s.tick_helpers
                    + s.chunk_decoders
                    + s.particles;
                if battery || cores < 8 {
                    assert!(sum <= cores.max(3), "{cores} {battery}: {s:?}");
                }
                assert_eq!(sizing(battery, cores, Pool::TickHelper), s.tick_helpers);
                assert_eq!(sizing(battery, cores, Pool::ChunkDecoder), s.chunk_decoders);
                assert_eq!(
                    sizing(battery, cores, Pool::Jobs),
                    if battery {
                        cores.saturating_sub(1).max(1).div_ceil(2)
                    } else {
                        cores.saturating_sub(1).max(1)
                    }
                );
                let old_sample = if cores >= 8 {
                    (cores * 2 / 3).min(8)
                } else {
                    (cores / 4).clamp(1, 3)
                };
                assert!(s.lod_sampling <= old_sample + 1);
                assert!(s.lod_meshing <= cores.saturating_sub(old_sample + 1).clamp(1, 16));
                assert!(s.tick_helpers <= cores.clamp(1, 8).saturating_sub(1).max(1));
                assert!(s.chunk_decoders <= cores.clamp(1, 4));
                assert!(s.particles <= (cores / 2).clamp(1, 4) - 1);
            }
            let normal = super::secondary(false, cores);
            let battery = super::secondary(true, cores);
            assert!(battery.lod_sampling <= normal.lod_sampling);
            assert!(battery.lod_meshing <= normal.lod_meshing);
            assert!(battery.tick_helpers <= normal.tick_helpers);
            assert!(battery.chunk_decoders <= normal.chunk_decoders);
            assert!(battery.particles <= normal.particles);
        }
    }

    #[test]
    fn the_table_sizes_every_pool_and_halves_it() {
        let pools = [
            Pool::Jobs,
            Pool::TickHelper,
            Pool::ChunkDecoder,
            Pool::SaveCompression,
            Pool::Net,
            Pool::ChunkEncode,
        ];
        let table = [
            (8, [7, 7, 4, 4, 4, 7]),
            (12, [11, 7, 4, 6, 6, 11]),
            (16, [15, 7, 4, 8, 8, 15]),
            (32, [31, 7, 4, 16, 16, 31]),
        ];
        for (cores, original) in table {
            for (pool, old) in pools.into_iter().zip(original) {
                assert_eq!(sizing(false, cores, pool), old, "{cores} {pool:?}");
                assert!(
                    sizing(true, cores, pool) <= old.div_ceil(2),
                    "{cores} {pool:?}"
                );
            }
        }
    }

    /// The first answer wins, so a pool started before the setting changed keeps
    /// the size it was counted at. No other test in this crate reads [`battery`].
    #[test]
    fn the_battery_setting_is_fixed_the_first_time() {
        set_battery(true);
        assert!(battery());
        set_battery(false);
        assert!(battery());
    }

    /// A plain Jobs pool is the streaming pool's own automatic count, so the table
    /// changed nothing for it while Battery Mode is off.
    #[test]
    fn jobs_matches_the_streaming_pools_own_count() {
        assert_eq!(
            sizing(false, crate::usable_cores(), Pool::Jobs),
            crate::default_workers()
        );
    }
}
