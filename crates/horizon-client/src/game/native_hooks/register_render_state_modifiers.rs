use super::*;

impl Game<'_> {
    /// Registers entity render-state modifiers once at client startup.
    pub(in crate::game) fn native_register_render_state_modifiers(
        context: &mod_api::RegistrationContext,
        modifiers: &mut dyn mod_api::RenderStateModifiers,
    ) {
        Self::fire_register_render_state_modifiers(context, modifiers);
    }
}
