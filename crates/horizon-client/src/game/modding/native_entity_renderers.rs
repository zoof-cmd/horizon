//! Entity types drawn by mods' renderers on the client: `native_register_entity_renderers`
//! (NeoForge's `EntityRenderersEvent.RegisterRenderers`) is asked once at start, before resources
//! load, and every resource load resolves the registrations into the slots the draw routes read, so
//! a frame hands an entity to its type's renderer without a lookup by name or a scan over the mods.
//! The renderer draws through the shared drawing boundary (`BlockEntityDrawContext`) for native and
//! wasm mods alike.
//!
//! The routes that read the table so far: the content mods' thrown types
//! (`ProjectileKind::Thrown`, by [`ThrownType::slot`]) and the living types drawn as mobs (by
//! their shared `MobType`, which the game's types never replace while it runs), whose renderer
//! draws in place of the model and its vanilla layers, and resident general types (by catalog slot).
//! Each other entity family becomes a route of
//! its own; until then a registration for one of its types is kept and the type keeps its drawing.
//! Each load also asks for the layers of the living renderers (`native_entity_layers`), which draw
//! through the same guard ([`Game::guarded_entity_draw`]).
use super::{
    Game, host::draw::GameBlockEntityDrawContext, native_block_entity_draw::BlockEntityDraw,
};
use glam::{DVec3, Mat4};
use horizon_client::{
    block_entity_render::diffuse_lights,
    fast_hash::FxHashMap,
    mesher::Vertex,
    mobs::{Mob, MobType},
    projectiles::ThrownType,
};
use mod_api::{BlockEntityDrawContext, EntityRenderState, EntityRenderer};
use std::{
    collections::{BTreeMap, HashMap},
    sync::{
        Arc, OnceLock, PoisonError, RwLock,
        atomic::{AtomicBool, Ordering},
    },
};

/// The registrations, by entity type, the last one for a type winning: kept once at start.
static REGISTERED: OnceLock<BTreeMap<String, Arc<dyn EntityRenderer>>> = OnceLock::new();

/// The registrations when no mod registered any (and before the start registered them).
static NO_RENDERERS: BTreeMap<String, Arc<dyn EntityRenderer>> = BTreeMap::new();

/// The table the last resource load resolved; none before the first.
static TABLE: RwLock<Option<EntityRendererTable>> = RwLock::new(None);

/// Whether the last load resolved a renderer for any living type: a frame checks only this for
/// each mob when none was registered.
static ANY_LIVING: AtomicBool = AtomicBool::new(false);

/// The player's entity type: its model goes by its skin, not by entity type.
const PLAYER: &str = "minecraft:player";

/// Keeps the mods' registrations, once per process (false when they already were).
pub(super) fn register(renderers: BTreeMap<String, Arc<dyn EntityRenderer>>) -> bool {
    REGISTERED.set(renderers).is_ok()
}

/// A mod's renderer or layer as a load resolved it, and whether it has failed (then it is asked no
/// more until the next resource load resolves it again).
pub(in crate::game) struct Resolved<T: ?Sized> {
    pub(super) inner: Arc<T>,
    pub(super) failed: AtomicBool,
}

impl<T: ?Sized> Resolved<T> {
    pub(super) fn new(inner: Arc<T>) -> Self {
        Self {
            inner,
            failed: AtomicBool::new(false),
        }
    }
}

/// The registered renderers, by the slot each draw route reads: rebuilt on every resource load.
pub(super) struct EntityRendererTable {
    /// By [`ThrownType::slot`].
    thrown: Vec<Option<Arc<Resolved<dyn EntityRenderer>>>>,
    /// By the address of the mob type the game shares with every mob of the type.
    living: FxHashMap<usize, Arc<Resolved<dyn EntityRenderer>>>,
    /// By the frozen general entity type slot.
    general: Vec<Option<Arc<Resolved<dyn EntityRenderer>>>>,
}

impl EntityRendererTable {
    /// The table for `registered`, with `thrown` the content mods' thrown types, `mobs` the
    /// living types the game draws as mobs, `general` the declared general types, and `known`
    /// whether an id is any other entity type; and the
    /// ids of the registrations for no entity type, which it leaves out. A registration for a
    /// known type no route reads yet is kept silently: the type keeps its own drawing.
    pub(super) fn resolve(
        registered: &BTreeMap<String, Arc<dyn EntityRenderer>>,
        thrown: &[ThrownType],
        mobs: &HashMap<String, Arc<MobType>>,
        general: &super::general::GeneralTypeCatalog,
        known: impl Fn(&str) -> bool,
    ) -> (Self, Vec<String>) {
        let mut table = Self {
            thrown: thrown.iter().map(|_| None).collect(),
            living: FxHashMap::default(),
            general: (0..general.len()).map(|_| None).collect(),
        };
        let mut unknown = Vec::new();
        for (id, renderer) in registered {
            let resolved = || Arc::new(Resolved::new(renderer.clone()));
            if let Some(slot) = general.slot(id) {
                table.general[slot] = Some(resolved());
            } else if let Some(t) = thrown.iter().find(|t| t.id == id) {
                table.thrown[t.slot] = Some(resolved());
            } else if let Some(kind) = mobs.get(id).filter(|_| id != PLAYER) {
                table.living.insert(Arc::as_ptr(kind) as usize, resolved());
            } else if !known(id) {
                unknown.push(id.clone());
            }
        }
        (table, unknown)
    }

    /// The renderer of the thrown type `t`, when a mod registered one.
    pub(super) fn thrown(&self, t: &ThrownType) -> Option<&Arc<Resolved<dyn EntityRenderer>>> {
        self.thrown.get(t.slot)?.as_ref()
    }

    /// The renderer of `mob`'s type, when a mod registered one for it.
    pub(super) fn living(&self, mob: &Mob) -> Option<&Arc<Resolved<dyn EntityRenderer>>> {
        self.living.get(&(Arc::as_ptr(&mob.kind) as usize))
    }
}

/// Renderers for a general pass, cloned once instead of locking for every row.
fn general_renderers() -> Vec<Option<Arc<Resolved<dyn EntityRenderer>>>> {
    let table = TABLE.read().unwrap_or_else(PoisonError::into_inner);
    table.as_ref().map_or_else(Vec::new, |table| {
        if table.general.iter().any(Option::is_some) {
            table.general.clone()
        } else {
            Vec::new()
        }
    })
}

/// The renderer the last resource load resolved for the thrown type `t`, when a mod registered one.
pub(in crate::game) fn thrown_renderer(
    t: &ThrownType,
) -> Option<Arc<Resolved<dyn EntityRenderer>>> {
    let table = TABLE.read().unwrap_or_else(PoisonError::into_inner);
    table.as_ref()?.thrown(t).cloned()
}

/// The renderer the last resource load resolved for `mob`'s type, when a mod registered one: with
/// none registered for any living type, one flag check, with no lock and no lookup.
pub(in crate::game) fn living_renderer(mob: &Mob) -> Option<Arc<Resolved<dyn EntityRenderer>>> {
    if !ANY_LIVING.load(Ordering::Relaxed) {
        return None;
    }
    let table = TABLE.read().unwrap_or_else(PoisonError::into_inner);
    table.as_ref()?.living(mob).cloned()
}

impl Game<'_> {
    /// Draws resident general rows for single-player and LAN hosts. Remote clients do not yet
    /// receive these rows. The frame uses the row's id and current yaw/pitch; partial comes
    /// from the frame, age defaults to zero (not stored), and living is None. Previous rotation
    /// is not stored, so rotation cannot be interpolated. Position is interpolated separately.
    pub(in crate::game) fn general_entity_geometry(
        &self,
        camera: DVec3,
        alpha: f64,
        out: &mut Vec<Vertex>,
    ) {
        let renderers = general_renderers();
        if renderers.is_empty() {
            return;
        }
        let catalog = super::general::general_type_catalog();
        for row in &self.resident_entities.general.rows {
            let Some(Some(renderer)) = renderers.get(row.type_slot) else {
                continue;
            };
            if self.hides_as_camera(row.id) {
                continue;
            }
            let at = row.previous.lerp(row.position, alpha);
            let pos = DVec3::new(at.x, at.y, at.z);
            let relative = pos - camera;
            let (width, height) = catalog.dimensions(row.type_slot);
            let range = ((width + height + width) / 3.0).max(1.0) * 64.0 * self.view_scale();
            if relative.length_squared() >= range * range {
                continue;
            }
            let block = [at.x.floor() as i32, at.y.floor() as i32, at.z.floor() as i32];
            let light = self.world.light(block[0], block[1], block[2]);
            let packed = (u32::from(light >> 4) * 16) | ((u32::from(light & 15) * 16) << 8);
            let state: EntityRenderState = mod_api::__private::built::EntityRenderState {
                id: row.id,
                partial: alpha as f32,
                age: 0.0,
                yaw: row.rotation[0],
                pitch: row.rotation[1],
                living: None,
            }
            .into();
            self.mark_motion(out.len(), (1 << 32) | u64::from(row.id));
            self.mark_entity(out.len(), catalog.key(row.type_slot));
            self.mod_entity_renderer_geometry(renderer, &state, relative, block, packed, out);
        }
        self.mark_motion(out.len(), 0);
    }

    /// Resolves the registered renderers against the entity types of the resources now loaded, then
    /// asks for the living renderers' layers: at the first load and on every reload after it. A
    /// registration for no entity type is logged with its id.
    pub(in crate::game) fn resolve_entity_renderers(&self) {
        let registered = REGISTERED.get().unwrap_or(&NO_RENDERERS);
        let rows = super::entity_type_rows::entity_type_rows(&self.options.resources);
        let (table, unknown) = EntityRendererTable::resolve(
            registered,
            horizon_client::projectiles::thrown_types(),
            self.res.mob_types(),
            super::general::general_type_catalog(),
            |id| rows.contains(id),
        );
        for id in unknown {
            log::warn!(
                "Horizon: an entity renderer is registered for {id}, which is no entity type; it is left out"
            );
        }
        let any_living = !table.living.is_empty();
        *TABLE.write().unwrap_or_else(PoisonError::into_inner) = Some(table);
        ANY_LIVING.store(any_living, Ordering::Relaxed);
        self.resolve_entity_layers(&rows, registered);
    }

    /// Draws `entity` with `resolved`'s renderer, at `at` relative to the camera (`block` the
    /// block it stands in), lit by `light` as the entity pass packs it: true when it drew, and the
    /// type's own drawing is left out. False, with nothing it drew kept, when it fails this frame
    /// and from then until the next resource load resolves it again.
    pub(in crate::game) fn mod_entity_renderer_geometry(
        &self,
        resolved: &Resolved<dyn EntityRenderer>,
        entity: &EntityRenderState,
        at: DVec3,
        block: [i32; 3],
        light: u32,
        out: &mut Vec<Vertex>,
    ) -> bool {
        let pose = Mat4::from_translation(at.as_vec3());
        self.guarded_entity_draw(
            &resolved.failed,
            entity.partial,
            block,
            pose,
            light,
            out,
            |draw| resolved.inner.submit(entity, draw),
        )
    }

    /// Runs one mod renderer's or layer's `submit` on a draw posed at `pose` (`block` the block the
    /// entity stands in, lit by `light`), adding to `out`: true when it drew. An `Err`, a panic and
    /// a refused or trapped wasm call (an `Err` from the proxy) all drop what it drew this frame,
    /// log once and set `failed`, after which it is asked no more until the next resource load
    /// resolves it again.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::game) fn guarded_entity_draw(
        &self,
        failed: &AtomicBool,
        partial: f32,
        block: [i32; 3],
        pose: Mat4,
        light: u32,
        out: &mut Vec<Vertex>,
        submit: impl FnOnce(&mut dyn BlockEntityDrawContext) -> Result<(), String>,
    ) -> bool {
        if failed.load(Ordering::Relaxed) {
            return false;
        }
        let start = out.len();
        let mut surface = BlockEntityDraw::posed(
            partial,
            self.world.game_time,
            light,
            block,
            pose,
            diffuse_lights(self.nether_lighting()),
            std::mem::take(out),
        )
        .animated(self.animation_time());
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            submit(&mut GameBlockEntityDrawContext {
                game: self,
                surface: &mut surface,
            })
        }))
        .unwrap_or_else(|_| Err("it panicked".into()));
        *out = surface.into_vertices();
        let Err(error) = result else {
            return true;
        };
        out.truncate(start);
        if !failed.swap(true, Ordering::Relaxed) {
            log::warn!(
                "Horizon: an entity renderer or layer failed ({error}); it is asked no more until resources reload"
            );
        }
        false
    }
}
