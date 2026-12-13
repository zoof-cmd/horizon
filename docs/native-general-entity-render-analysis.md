# Declared general entities: rendering gap (#21564)

Status: the local rendering route below is now implemented for single-player and LAN hosts. Remote general-entity tracking remains open; the analysis describes the original gap.

`declare_general_entity` is not a declaration of a `MobType` or a thrown
projectile. Its types live in `GeneralTypeCatalog`, and loaded instances live
in `resident_entities.general.rows` (`game/entities/general.rs`). The mob
render loop (`game/mobs/creatures/mod.rs`) only walks `self.mobs`. The native
renderer table (`game/modding/native_entity_renderers.rs`) resolves only
thrown slots and `self.res.mob_types()`; `known` checks the resource
`entity-types.json`, not the general catalog. Consequently a general type has
no draw route, and may also be reported as unknown. Changing only `known` or
`living_renderer` cannot draw a general row.

There is also a network boundary, not just a missing draw call. LAN tracking
in `game/network/lan_entities.rs` has no general-row state route. On the
receiving side `AddEntity` resolves its numeric kind through the remote
entity-type registry (`game/network/remote/apply_packet.rs`), then
`spawn_entity_body` (`game/network/remote/entities.rs`) constructs a `Mob`
only if the type is in the resource mob table. General rows are not created
there; generic remote tracking alone is not a drawable entity. Movement and
removal would likewise need to update a client-side general representation.
A local-only draw loop would not fix entities viewed by a remote client.

## Follow-up plan

1. Specify and implement general-type registration and tracking across the
   connection, including spawn identity, initial state, movement, removal,
   dimensions and compatible handling of missing/mismatched mods. Exercise a
   server-to-client spawn/update/remove round trip. Coordinate with #18407.
2. Resolve renderers against general catalog slots, keeping the existing
   thrown and living paths and failure isolation. Draw general instances in
   the entity pass with interpolated position, rotation, lighting, visibility
   and culling; retain the previous no-renderer behavior. Define render state
   fields not currently stored on a general row rather than inventing values.
3. Add a native-mod regression test that declares a general type, registers a
   renderer and verifies invocation from the real draw route, including a
   remote tracked instance and an unregistered type. Cover reload/failure.
4. Address the separate widened render bounds and riding requirements with
   their own API and lifecycle tests.
