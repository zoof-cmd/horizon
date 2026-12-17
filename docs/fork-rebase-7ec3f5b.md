# Fork integration onto 7ec3f5b

All textual conflicts from the merge of 83fb8bb have been resolved. The integration
builds and passes CI on `dc1086d750` (run `49961314615`, release
`test-test-full-7ec3f5b-dc1086d`); the combined graphics paths are covered by that
build.

- `crates/horizon-client-render/src/entity.wgsl` → upstream unwarped sky plus fork's far-plane late sky, using upstream's unwarped vertex path.
- `crates/horizon-client-render/src/gfx/flat.rs` → upstream scratch cleanup plus fork's submitted-range tracking.
- `crates/horizon-client/src/game/interface/perspective.rs` → both independent tests, upstream detached camera and fork parked-pointer preview.
- `crates/horizon-client/src/game/network/remote/apply_packet.rs` → use the fork's shared `horizon_protocol::chunk_batch::BatchSize` for both the game and bots. Its initial rate, elapsed-time measurement, clamp and smoothing match the upstream calculator; chunk decoding remains on the fork's asynchronous decoder, independently of batch pacing. Each remote connection and replay gets its own calculator.
- `crates/horizon-client/src/game/network/remote_chunks.rs` → both upstream heightmap and fork asynchronous decoder tests.
- `crates/horizon-client-render/src/gfx/native_post.rs` → fork Hi-Z bindings with upstream texture-entry API.
- `crates/horizon-client-render/src/streaming.rs` → upstream failed-generation tracking and fork load retries retained separately.
- `crates/horizon-client/assets/horizon/lang/en_us.json` → retain both upstream and fork translation entries.
- `crates/horizon-client-render/src/lod.rs` → retain upstream waiting-source queues with fork's shared secondary thread budget and matching tests.
- `crates/horizon-client/src/game/modding/native_entity_refs.rs` → retain fork entity index and upstream TNT-grid fallback and ordering.
- `crates/horizon-client-render/src/gfx/world_post.rs` → retain upstream warped reprojection and fork upscaling sizes and object motion, with distinct field names.
- `crates/horizon-client-render/src/world_post.wgsl` → combine upstream warp reprojection and fork TAA upscaling/object motion; uniform layout follows Rust.
- `crates/horizon-client-render/src/graphics_ui.rs` → retain independent upstream settings and fork Bedrock HUD tests.
- `crates/horizon-client-render/src/gfx/frame_gen.rs` → reuse fork object-motion pass for TAA and frame generation with upstream warp parameters and reprojection.
- `crates/horizon-client-render/src/gfx.rs` → retain fork mesh shaders and frame generation over packs, upstream post-pack mod primitives and warp-aware camera motion.

### Level events with an excluded player

`LevelsBackendMut::level_level_event_except` excludes a resolved `PlayerRef` by UUID. It suppresses local playback for the host and filters LAN guests through the event queue. A stale player, unavailable level or invalid event data is refused. The existing event method delegates with no exclusion.

### Narrow LevelHost reads

Added defaulted `biome_at`, `is_raining`, `can_see_sky`, and `has_water_ticket`. The read-only game host delegates to the level backend; the block write host reads rain, sky light and tickets directly and uses the current level's biome zoom and loaded chunks for biome lookup. Other hosts without level access retain safe defaults.

### Unfinalized mob spawning

`LevelsBackendMut::level_spawn_mob_unfinalized` uses the raw construction and join path without `finalize_spawn` or vanilla finalization. It applies the same level, bounds and loaded-chunk checks as `level_spawn_mob`. Dragons use their existing dedicated join path and skip its finalization rolls.

### Maximum air supply

`entity_set_max_air_supply` / `entity_max_air_supply` are implemented for mobs:
- Mob state stores an optional override in `Extra.max_air_supply` (saved as NBT key `MaxAirSupply`, non-vanilla).
- `Mob::max_air_supply()` returns the override when set, otherwise the species default (300, dolphin 4800, axolotl 6000).
- Breathing, drowning and air refill logic in `ai.rs` reads `m.max_air_supply()` and automatically respects the override.
- `entity_set_max_air_supply` clamps current air to the new maximum and sets `needs_sync`.
- Persistence: the override is saved with the mob and restored on load.

Limitations:
- Players and LAN guests: setter returns `false` (their maximum is fixed at 300, matching Java where the MORE_AIR effect does not apply to players).
- Client bubble bar: continues to compute the maximum from species locally (no synchronization of the override to clients); this matches Java behaviour where the client also derives the maximum from the entity type.
