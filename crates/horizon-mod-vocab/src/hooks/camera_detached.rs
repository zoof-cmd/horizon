//! Whether the world renderer treats the local camera as detached.

pub trait Hooks {
    /// Override the world-rendering interpretation of `Camera.isDetached` once per frame.
    /// `vanilla` is the camera's original value and `detached` starts equal to it. The final
    /// result is `vanilla || detached`, so a listener cannot attach a vanilla-detached camera.
    /// Enabling it admits the local body to the ordinary world pass and changes the shader's
    /// first-person camera flag, without moving the camera or changing hands, HUD or scope.
    /// Not asked while sleeping, spectating or using studio freecam. When the body is already
    /// admitted this way, `render_first_person_body` is not called for a second body pass.
    #[hook(
        side = "client",
        contract = "listen",
        cancellable = false,
        neoforge = "none (NeoForge has no camera detached event)"
    )]
    fn camera_detached();
}
