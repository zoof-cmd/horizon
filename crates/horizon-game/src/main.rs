//! Horizon: native Rust client for Minecraft Java Edition 26.3 gameplay.
#![deny(unsafe_code)]

/// Identifies this executable as the game for launcher imports. `main` reads it so the
/// linker keeps it; it carries neither an API version nor a per-build id.
static GAME_IDENTITY: [u8; horizon_mod_package::game_identity::MARK.len()] =
    horizon_mod_package::game_identity::MARK;

#[allow(unsafe_code)]
fn main() {
    #[cfg(any(target_os = "linux", target_os = "windows"))]
    if let Some(path) = horizon_game::default_vulkan_cache_path(
        std::env::var_os("HORIZON_VK_PIPELINE_CACHE").as_deref(),
    ) {
        // SAFETY: this is the start of main, before the game creates any threads.
        unsafe { std::env::set_var("HORIZON_VK_PIPELINE_CACHE", path) };
    }
    horizon_guest_stack::run_main(|| {
        std::hint::black_box(&GAME_IDENTITY);
        horizon_game::main();
    });
}
