//! The client registration hook for entity render-state modifiers.

pub trait Hooks {
    /// Register modifiers for entity types or player models, once at client startup. For living
    /// mobs and players they run in registration order after extraction and before the registered
    /// renderer and layers read the state. Entity families with other draw paths are not yet
    /// supported. A synthetic GUI entity has no live entity handle. A modifier that panics has its
    /// edits discarded and is disabled for the session. Each draw starts with an empty state.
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
