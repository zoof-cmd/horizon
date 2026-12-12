//! The official game executable (docs/layers.md, "How a Horizon crate plugs in").
#![deny(unsafe_code)]

/// The game identity marker for launcher imports, retained by `main`.
static GAME_IDENTITY: [u8; horizon_game::GAME_IDENTITY.len()] = horizon_game::GAME_IDENTITY;

#[allow(unsafe_code)]
fn main() {
    #[cfg(any(target_os = "linux", target_os = "windows"))]
    if let Some(path) = horizon_game::default_vulkan_cache_path(
        std::env::var_os("HORIZON_VK_PIPELINE_CACHE").as_deref(),
    ) {
        // SAFETY: this is the start of main, before the game creates any threads.
        unsafe { std::env::set_var("HORIZON_VK_PIPELINE_CACHE", path) };
    }
    horizon_game::run_main(|| {
        std::hint::black_box(&GAME_IDENTITY);
        horizon_official::register();
        horizon_game::main();
    });
}
