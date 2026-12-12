//! Conservative section candidates for the native entity-list query.
//!
//! A list stamp changes on every mutable borrow, including lifts and restores.
//! Rebuilding on a changed stamp is deliberately conservative: unlike the
//! networking tracker, it also observes edits made inside mod callbacks.
use horizon_client::fast_hash::FxHashMap;
use horizon_client::join_seq::ListStamp;
use horizon_core::geometry::Aabb;

use super::EntityHandle;
use crate::game::Game;

type Section = (i32, i32, i32);
const MAX_SECTIONS: u64 = 4096;

fn sections(bounds: Aabb) -> Option<(Section, Section)> {
    let lo = bounds.min_position();
    let hi = bounds.max_position();
    let coords = [lo.x, lo.y, lo.z, hi.x, hi.y, hi.z];
    if coords
        .iter()
        .any(|v| !v.is_finite() || v.abs() > 30_000_000.0)
    {
        return None;
    }
    let s = |v: f64| (v / 16.0).floor() as i32;
    let (lo, hi) = ((s(lo.x), s(lo.y), s(lo.z)), (s(hi.x), s(hi.y), s(hi.z)));
    let size = (i64::from(hi.0) - i64::from(lo.0) + 1)
        .checked_mul(i64::from(hi.1) - i64::from(lo.1) + 1)?
        .checked_mul(i64::from(hi.2) - i64::from(lo.2) + 1)?;
    (size > 0 && size as u64 <= MAX_SECTIONS).then_some((lo, hi))
}

fn visit_sections((lo, hi): (Section, Section), mut visit: impl FnMut(Section)) {
    for x in lo.0..=hi.0 {
        for y in lo.1..=hi.1 {
            for z in lo.2..=hi.2 {
                visit((x, y, z));
            }
        }
    }
}

#[derive(Default)]
struct Grid {
    cells: FxHashMap<Section, Vec<usize>>,
}

impl Grid {
    fn insert(&mut self, bounds: Aabb, order: usize) -> Option<()> {
        visit_sections(sections(bounds)?, |section| {
            self.cells.entry(section).or_default().push(order);
        });
        Some(())
    }

    fn candidates(&self, bounds: Aabb) -> Option<Vec<usize>> {
        let mut result = Vec::new();
        visit_sections(sections(bounds)?, |section| {
            if let Some(entries) = self.cells.get(&section) {
                result.extend_from_slice(entries);
            }
        });
        result.sort_unstable();
        result.dedup();
        Some(result)
    }
}

#[derive(Default)]
struct Bucket {
    grid: Grid,
    handles: Vec<EntityHandle>,
}

#[derive(Default)]
pub(in crate::game) struct EntityQueryIndex {
    stamps: Vec<ListStamp>,
    buckets: Vec<Option<Bucket>>,
}

impl EntityQueryIndex {
    fn observe_stamps(&mut self, stamps: Vec<ListStamp>) -> bool {
        if self.stamps == stamps {
            return false;
        }
        self.buckets.resize_with(stamps.len(), || None);
        for (i, stamp) in stamps.iter().enumerate() {
            if self.stamps.get(i) != Some(stamp) {
                self.buckets[i] = None;
            }
        }
        self.stamps = stamps;
        true
    }

    pub(super) fn needs_rebuild(&self, index: usize) -> bool {
        self.buckets[index].is_none()
    }

    pub(super) fn rebuild_list(
        &mut self,
        index: usize,
        entries: impl Iterator<Item = (EntityHandle, Aabb)>,
    ) -> Option<()> {
        let mut bucket = Bucket::default();
        for (handle, bounds) in entries {
            bucket.grid.insert(bounds, bucket.handles.len())?;
            bucket.handles.push(handle);
        }
        self.buckets[index] = Some(bucket);
        Some(())
    }

    /// None means the caller must use the complete scan.
    pub(in crate::game) fn candidates(
        &mut self,
        game: &Game<'_>,
        bounds: Aabb,
    ) -> Option<Vec<EntityHandle>> {
        if self.observe_stamps(game.entity_list_stamps()) {
            return None;
        }
        game.rebuild_entity_query_lists(self)?;
        let mut result = Vec::new();
        for bucket in &self.buckets {
            let bucket = bucket.as_ref()?;
            for i in bucket.grid.candidates(bounds)? {
                result.push(bucket.handles[i]);
            }
        }
        Some(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_core::geometry::Vec3;

    fn bbox(x: f64, y: f64, z: f64, width: f64) -> Aabb {
        Aabb::new(
            Vec3::new(x, y, z),
            Vec3::new(x + width, y + width, z + width),
        )
    }

    #[test]
    fn section_candidates_match_ordered_scan_after_edits() {
        let mut state = 0x123456789abcdefu64;
        let mut random = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let mut entities = Vec::new();
        for step in 0..500 {
            match random() % 4 {
                0 if !entities.is_empty() => {
                    let i = random() as usize % entities.len();
                    entities.remove(i);
                }
                1 if !entities.is_empty() => {
                    let i = random() as usize % entities.len();
                    entities[i] = bbox((random() % 400) as f64 - 200.0, -17.0, 15.9, 35.0);
                }
                _ => entities.push(bbox(
                    (random() % 400) as f64 - 200.0,
                    (random() % 80) as f64 - 40.0,
                    (random() % 400) as f64 - 200.0,
                    if step % 9 == 0 { 40.0 } else { 1.0 },
                )),
            }
            let mut grid = Grid::default();
            for (i, &bounds) in entities.iter().enumerate() {
                grid.insert(bounds, i).unwrap();
            }
            for _ in 0..8 {
                let query = bbox(
                    (random() % 400) as f64 - 200.0,
                    (random() % 80) as f64 - 40.0,
                    (random() % 400) as f64 - 200.0,
                    24.0,
                );
                let actual: Vec<_> = grid
                    .candidates(query)
                    .unwrap()
                    .into_iter()
                    .filter(|&i| query.intersects(entities[i]))
                    .collect();
                let expected: Vec<_> = entities
                    .iter()
                    .enumerate()
                    .filter_map(|(i, &b)| query.intersects(b).then_some(i))
                    .collect();
                assert_eq!(actual, expected);
            }
        }
    }

    #[test]
    fn extreme_queries_fall_back() {
        assert!(sections(bbox(0.0, 0.0, 0.0, 1_000_000.0)).is_none());
        assert!(sections(bbox(f64::NAN, 0.0, 0.0, 1.0)).is_none());
    }

    #[test]
    fn only_changed_list_is_invalidated() {
        use horizon_client::join_seq::{JoinList, JoinSeq, Joined};

        struct Entity {
            join: JoinSeq,
            x: i32,
        }
        impl Joined for Entity {
            fn join_seq(&self) -> JoinSeq {
                self.join
            }
            fn set_join_seq(&mut self, join: JoinSeq) {
                self.join = join;
            }
        }
        let a = JoinList::<Entity>::default();
        let mut b = JoinList::<Entity>::default();
        let mut index = EntityQueryIndex::default();
        assert!(index.observe_stamps(vec![a.stamp(), b.stamp()]));
        index.buckets[0] = Some(Bucket::default());
        index.buckets[1] = Some(Bucket::default());
        assert!(!index.observe_stamps(vec![a.stamp(), b.stamp()]));
        b.push(Entity {
            join: JoinSeq::UNJOINED,
            x: 0,
        });
        assert!(index.observe_stamps(vec![a.stamp(), b.stamp()]));
        assert!(!index.needs_rebuild(0));
        assert!(index.needs_rebuild(1));
        index.buckets[1] = Some(Bucket::default());
        b[0].x = 32;
        assert!(index.observe_stamps(vec![a.stamp(), b.stamp()]));
        assert!(!index.needs_rebuild(0));
        assert!(index.needs_rebuild(1));
        assert_eq!(b[0].x, 32);
    }
}
