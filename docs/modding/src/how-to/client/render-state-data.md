# Adding data to an entity render state

A renderer or layer has no live host, but it can read values a modifier copied into the entity's
frame after extraction. Use this for per-entity inputs needed during drawing rather than keeping them
on a renderer shared by every entity of a type. The counterpart in NeoForge is
`RegisterRenderStateModifiersEvent`, with typed `ContextKey` values. Horizon's string-named keys
have different identity rules from NeoForge's keys; use the same namespaced name and type on both
sides. There is no claim of a direct Fabric event equivalent.

## Write and register a modifier

A native client mod registers modifiers once at startup, before resources load. In this example a
modifier puts the entity's id into its frame; a real one can inspect `host` and the optional live
`entity` and copy the inputs it needs. `entity` can be `None`, for example in a synthetic GUI
preview, so do not retain it across frames.

```rust,ignore
use mod_api::*;
use std::sync::Arc;

struct AddMarker;
impl EntityRenderStateModifier for AddMarker {
    fn modify(
        &self,
        _host: &dyn ClientHost,
        _entity: Option<EntityRef>,
        state: &mut EntityRenderState,
    ) {
        let key = RenderDataKey::<i64>::new("example:entity_id");
        // Values are bounded; leave the previous state unchanged if insertion is refused.
        let _ = state.set_render_data(&key, i64::from(state.id));
    }
}

#[derive(Default)]
struct Mod;

#[mod_api::horizon_mod]
impl Hooks for Mod {
    fn register_render_state_modifiers(
        &self,
        _context: &RegistrationContext,
        event: &mut RegisterRenderStateModifiersEvent<'_>,
    ) {
        event.modifiers.register(
            LayerTarget::Entity("minecraft:zombie".into()),
            Arc::new(AddMarker),
        ).unwrap();
    }
}
```

To target players, register `LayerTarget::Player(PlayerModel::Wide)` and/or
`LayerTarget::Player(PlayerModel::Slim)`. Registration of
`LayerTarget::Entity("minecraft:player".into())` is refused. Multiple modifiers for a target run
in registration order. A modifier that panics has its edits discarded and is disabled for the
session; later modifiers can still run.

## Read during submission

In an [`EntityRenderer`](entity-renderers.md) or [`EntityRenderLayer`](entity-layers.md), construct
the same key and read it from the supplied `EntityRenderState`:

```rust,ignore
let key = RenderDataKey::<i64>::new("example:entity_id");
if let Some(id) = entity.render_data(&key) {
    // Use *id to choose what to draw for this entity.
}
```

`render_data` returns `None` if the name is absent or the stored value has a different type. Equal
string names identify the same slot, including across native and wasm; choose a unique namespaced
name to avoid colliding with another mod. Storing a value replaces the previous value with that
name, including a value of another type.

## Limits and supported draws

- Only `bool`, `i32`, `i64`, `f32`, `f64`, `String` and `[f32; 3]` are supported. Values are
  serialized, not arbitrary native objects or pointers.
- A state holds at most **32 entries**. Key names must be nonempty and at most **256 UTF-8 bytes**;
  string values are also at most 256 UTF-8 bytes. `set_render_data` returns an error without
  changing the state if a limit is exceeded.
- Modifiers run for living mobs and players, and for content mods' thrown entities **when a
  registered renderer draws them**. Other entity families do not run these modifiers yet. Player
  models use their `Wide` or `Slim` target.
- Registration and the modifier callback are **native-only**, because the callback borrows the live
  client host. The resulting state crosses the wire: native **and wasm** renderers and layers can
  read its values with the same named key and type.
- Each draw starts with a fresh state; data does not carry over to another entity or frame. The
  modifier runs before the registered renderer and layers receive the state. With no modifiers
  registered, the draw checks a flag and does no modifier lookup or callback.
