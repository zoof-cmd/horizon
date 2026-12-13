//! The client registration hook for entity render-state modifiers.

pub trait Hooks {
    /// Register modifiers for entity types or player models, once at client startup. For living
    /// mobs, players, and content mods' thrown entities they run in registration order after
    /// extraction and before registered renderers and layers read the state. Other entity
    /// families are not yet supported. A synthetic GUI entity has no live entity handle. A
    /// modifier that panics has its edits discarded and is disabled for the session. Each draw
    /// starts with an empty state.
    ///
    /// Not on wasm: the modifier borrows the live native client host. Data it writes is available to wasm renderers and layers.
    #[hook(
        side = "client",
        contract = "listen",
        context = "registration",
        neoforge = "RegisterRenderStateModifiersEvent"
    )]
    fn register_render_state_modifiers();
}
