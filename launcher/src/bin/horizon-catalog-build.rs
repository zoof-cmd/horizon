//! CI-only wrapper around the same native build used by Zoof Launcher.
#[path = "horizon-native-build.rs"]
mod native_build;

fn main() {
    native_build::ci_main();
}
