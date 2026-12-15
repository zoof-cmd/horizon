//! Cargo runs the catalog builder as the rustc adapter of registry-bearing mods. That call
//! carries a plan in `HORIZON_NATIVE_REGISTRY_RUSTC_PLAN`; it is not a build, so it must not be
//! refused for lacking the CI consent flag.
use std::process::Command;

#[test]
fn the_catalog_builder_adapts_a_compiler_call_instead_of_asking_for_consent() {
    let root = tempfile::tempdir().unwrap();
    let plan = root.path().join("plan.json");
    // A plan this program accepts until the compiler itself is spawned: the missing compiler
    // makes the adapter fail, which proves the adapter ran rather than a build request being
    // refused.
    std::fs::write(
        &plan,
        r#"{"rustc":"/nonexistent-horizon-rustc","target":"x86_64-unknown-linux-gnu","search":[],"native":"/nonexistent","crates":{}}"#,
    )
    .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_horizon-catalog-build"))
        .env("HORIZON_NATIVE_REGISTRY_RUSTC_PLAN", &plan)
        .arg("/nonexistent-horizon-rustc")
        .arg("-vV")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    assert!(
        !stderr.contains("CI native code consent is required"),
        "{stderr}"
    );
}
