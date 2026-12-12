//! Zoof Launcher's native mod build: Horizon's own native build (`native_mods`), without the
//! launcher's window, instances or settings.
//!
//! ```text
//! horizon-native-build --build <game build> --resources <prepared resources> --sdk <prebuilt game>
//!     --source <source .tar.gz> [--revision <commit>] --home <game folder> --work <folder>
//! ```
//!
//! `--build` is an unpacked game release; `--resources` what `horizon-prepare` made for it;
//! `--home` the instance's game folder (its `horizon-native-mods/`, turned on in `horizon-mods.txt`);
//! `--sdk` the release's prebuilt game (`tools/prebuilt_game.py build` output, its
//! `horizon-prebuilt.json` naming the commit, the default `--revision`); `--source` the release's source archive.
//! Everything the build keeps (toolchain, Cargo home, caches, the built versions) goes into
//! `--work`, used as Horizon's launcher home; the inputs are hard-linked, never changed.
//!
//! Progress goes to stdout as JSON lines `{"label", "stage", "fraction"}`; the last line is
//! `{"built": <folder>}`: the game build with the mods, to start instead of `--build`. On failure
//! the exit status is 1 and the last line is `{"error": <text>}`.
use std::ffi::OsString;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

struct Args {
    build: PathBuf,
    resources: PathBuf,
    sdk: PathBuf,
    source: PathBuf,
    revision: String,
    home: PathBuf,
    work: PathBuf,
}

const USAGE: &str = "usage: horizon-native-build --build DIR --resources DIR --sdk DIR --source FILE \
                     [--revision COMMIT] --home DIR --work DIR";

fn parse(mut args: impl Iterator<Item = OsString>) -> Result<Args, String> {
    let value = |name: &str, args: &mut dyn Iterator<Item = OsString>| {
        args.next().ok_or_else(|| format!("{name} needs a value\n{USAGE}"))
    };
    let (mut build, mut resources, mut sdk, mut source, mut revision, mut home, mut work) =
        (None, None, None, None, None, None, None);
    while let Some(arg) = args.next() {
        let arg = arg.to_string_lossy().into_owned();
        let slot = match arg.as_str() {
            "--build" => &mut build,
            "--resources" => &mut resources,
            "--sdk" => &mut sdk,
            "--source" => &mut source,
            "--revision" => &mut revision,
            "--home" => &mut home,
            "--work" => &mut work,
            "-h" | "--help" => return Err(USAGE.into()),
            other => return Err(format!("unknown argument {other}\n{USAGE}")),
        };
        *slot = Some(value(&arg, &mut args)?);
    }
    let need = |name: &str, v: Option<OsString>| v.ok_or_else(|| format!("{name} is required\n{USAGE}"));
    let path = |name: &str, v: Option<OsString>| -> Result<PathBuf, String> {
        let p = PathBuf::from(need(name, v)?);
        std::path::absolute(&p).map_err(|e| format!("{}: {e}", p.display()))
    };
    let sdk = path("--sdk", sdk)?;
    // Without --revision: the commit the prebuilt game was built from.
    let revision = match revision {
        Some(revision) => revision.to_string_lossy().to_lowercase(),
        None => {
            let identity = sdk.join("horizon-prebuilt.json");
            let text = fs::read_to_string(&identity).map_err(|e| format!("{}: {e}", identity.display()))?;
            let json: serde_json::Value = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", identity.display()))?;
            json["commit"].as_str().unwrap_or_default().to_lowercase()
        }
    };
    if revision.len() != 40 || !revision.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("--revision must be a full 40-character commit".into());
    }
    Ok(Args {
        build: path("--build", build)?,
        resources: path("--resources", resources)?,
        sdk,
        source: path("--source", source)?,
        revision,
        home: path("--home", home)?,
        work: path("--work", work)?,
    })
}

fn line(value: serde_json::Value) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{value}");
    let _ = out.flush();
}

/// Makes `to` a copy of the folder `from` made of hard links (a copy where linking fails).
fn link_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        let kind = entry.file_type()?;
        if kind.is_dir() {
            link_tree(&entry.path(), &target)?;
        } else if kind.is_file() {
            if fs::hard_link(entry.path(), &target).is_err() {
                fs::copy(entry.path(), &target)?;
            }
        }
    }
    Ok(())
}

/// The game version a build plays, as its `research-lock.json` names it.
fn game_version(build: &Path) -> Result<String, String> {
    let lock = fs::read_to_string(build.join("research-lock.json"))
        .map_err(|e| format!("{}: {e}", build.join("research-lock.json").display()))?;
    let lock: serde_json::Value = serde_json::from_str(&lock).map_err(|e| e.to_string())?;
    lock["minecraft"]["version"]
        .as_str()
        .map(String::from)
        .ok_or_else(|| "research-lock.json names no Minecraft version".into())
}

/// Lays the game build out as the developer version `tag` of the launcher home: its files, its
/// commit in `developer.json`, its prepared resources where the launcher keeps them.
fn install_base(args: &Args, tag: &str) -> Result<(), String> {
    use horizon_launcher::backend;
    let dir = backend::version_dir(tag);
    if dir.join(".installed").is_file() {
        return Ok(());
    }
    let partial = dir.with_file_name(format!(".{tag}.partial"));
    let _ = fs::remove_dir_all(&partial);
    let failed = |e: std::io::Error| format!("{}: {e}", partial.display());
    link_tree(&args.build, &partial).map_err(failed)?;
    let _ = fs::remove_file(partial.join(".installed"));
    let resources = partial.join(".local/horizon-client").join(game_version(&args.build)?);
    let _ = fs::remove_dir_all(&resources);
    link_tree(&args.resources, &resources).map_err(failed)?;
    fs::write(
        partial.join("developer.json"),
        serde_json::json!({ "revision": args.revision }).to_string(),
    )
    .map_err(failed)?;
    let _ = fs::remove_dir_all(&dir);
    fs::rename(&partial, &dir).map_err(failed)?;
    fs::write(dir.join(".installed"), "").map_err(|e| e.to_string())
}

fn run(args: Args, ci: bool) -> Result<PathBuf, String> {
    // Before anything of the launcher's library reads them.
    std::env::set_var("HORIZON_LAUNCHER_HOME", &args.work);
    std::env::set_var("HORIZON_LAUNCHER_DEVELOPER_SDK", &args.sdk);
    fs::create_dir_all(&args.work).map_err(|e| format!("{}: {e}", args.work.display()))?;

    use horizon_launcher::native_mods;
    let tag = format!("developer-{}", &args.revision[..12]);
    install_base(&args, &tag)?;
    native_mods::headless::seed_source(&args.revision, &args.source)?;
    if ci {
        eprintln!(
            "Using the source archive provided for {}: no signed releases list pins a fork's commit.",
            args.revision
        );
    }
    // Zoof Launcher's builds are a fork's commits, which no published mod pins: try them all, and
    // leave out the ones that don't compile.
    native_mods::try_other_pins(true);
    if ci {
        horizon_launcher::backend::Settings::load().allow_native_mods()?;
        native_mods::trust_native_code();
    }
    let left_out = std::cell::RefCell::new(None);
    let progress = |step: native_mods::Step| {
        if ci && matches!(&step, native_mods::Step::LeftOut(_)) {
            *left_out.borrow_mut() = Some(step.label());
        }
        let progress = step.progress();
        line(serde_json::json!({
            "label": step.label(),
            "stage": format!("{:?}", progress.stage).to_lowercase(),
            "fraction": progress.fraction,
        }));
    };
    let consent = |_: &native_mods::RegistryInventory| true;
    let built = if ci {
        native_mods::headless::build_client_consented(&tag, &args.home, None, &progress, consent)
    } else {
        // The player allowed native mods in Zoof Launcher; their crates come from crates.io.
        native_mods::headless::build_client(&tag, &args.home, None, &progress, consent)
    }?;
    if let Some(reason) = left_out.into_inner() {
        return Err(reason);
    }
    Ok(built)
}

fn main() {
    // Cargo invokes this same program as the rustc adapter for registry-bearing mods: that call
    // carries the plan in HORIZON_NATIVE_REGISTRY_RUSTC_PLAN, not a build request.
    if let Some(code) = horizon_launcher::native_mods::internals_rustc_wrapper() {
        std::process::exit(code);
    }
    let result = parse(std::env::args_os().skip(1)).and_then(|args| run(args, false));
    match result {
        Ok(built) => line(serde_json::json!({ "built": built })),
        Err(error) => {
            line(serde_json::json!({ "error": error }));
            std::process::exit(1);
        }
    }
}

/// Separate CI command: the opt-in is deliberately not part of the player-facing command.
pub fn ci_main() {
    // The same dispatch as the player-facing command: cargo runs this binary as the rustc
    // adapter for registry-bearing mods, and that call must not ask for a build's consent.
    if let Some(code) = horizon_launcher::native_mods::internals_rustc_wrapper() {
        std::process::exit(code);
    }
    let mut args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let flag = "--i-consent-to-build-native-mods-in-ci";
    let Some(position) = args.iter().position(|arg| arg == flag) else {
        eprintln!("CI native code consent is required: {flag}");
        std::process::exit(2);
    };
    args.remove(position);
    eprintln!("CI operator explicitly consented to building the listed native mods and their dependencies.");
    let result = parse(args.into_iter()).and_then(|args| run(args, true));
    match result {
        Ok(built) => line(serde_json::json!({ "built": built })),
        Err(error) => {
            line(serde_json::json!({ "error": error }));
            std::process::exit(1);
        }
    }
}
