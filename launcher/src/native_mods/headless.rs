//! Native builds for another launcher (Zoof Launcher): no instance, no window, no consent record.
//!
//! The calling launcher keeps its own game builds, prepared resources and mods; `horizon-native-build`
//! lays them out as a developer version in a scratch `HORIZON_LAUNCHER_HOME` and calls
//! [`build_client`], which runs the same pipeline as [`super::build`] on it. The player's
//! permission to run native code was asked by the calling launcher.
use super::*;

/// Builds the native mods turned on in the game folder `home` (its `horizon-native-mods/` and
/// `horizon-mods.txt`) into a client build of `base` (an installed, prepared version) and
/// returns the built version's folder. Mods that fail are left out and the rest built again, as
/// in the window ([`isolated`]).
pub fn build_client(
    base: &str,
    home: &Path,
    profile: Option<Profile>,
    progress: impl Fn(Step),
    registry_consent: impl Fn(&RegistryInventory) -> bool,
) -> Result<PathBuf, String> {
    build_client_with_consent(base, home, profile, progress, registry_consent, false)
}

/// CI entry point: run the ordinary per-mod consent check on the staged source.
pub fn build_client_consented(
    base: &str,
    home: &Path,
    profile: Option<Profile>,
    progress: impl Fn(Step),
    registry_consent: impl Fn(&RegistryInventory) -> bool,
) -> Result<PathBuf, String> {
    build_client_with_consent(base, home, profile, progress, registry_consent, true)
}

fn build_client_with_consent(
    base: &str,
    home: &Path,
    profile: Option<Profile>,
    progress: impl Fn(Step),
    registry_consent: impl Fn(&RegistryInventory) -> bool,
    check_consent: bool,
) -> Result<PathBuf, String> {
    CANCEL.store(false, Ordering::Relaxed);
    logged(String::clone, &progress, |cache| {
        let lease = cache.map_err(str::to_owned)?;
        warn_legacy(home);
        let folder = installed_mods(home)?;
        let folder = folder.as_path();
        let profile = select_build_profile(Profile::default(), profile, || {
            planning::classify(folder, Some(base))
        })?;
        let built = isolated(
            |skip| {
                pipeline(
                    lease,
                    base,
                    folder,
                    profile,
                    Target::Client,
                    BuildOptions {
                        skip,
                        check_consent,
                        registry_consent: Some(&registry_consent),
                        ..BuildOptions::default()
                    },
                    &progress,
                )
            },
            &progress,
        )
        .map_err(String::from)?;
        if built.plan != Plan::UpToDate {
            progress(Step::Done {
                secs: built.secs,
                profile: built.profile,
                plan: built.plan,
            });
        }
        Ok(Target::Client.directory(&built.version))
    })
}

/// The name in a seeded source folder saying which archive it was unpacked from, and that the
/// folder is a source the caller provided rather than one a signed releases list pins.
pub(super) const LOCAL_SOURCE: &str = ".local-source";

/// The SHA-256 of the file `path`, read in pieces so a source archive is never held in memory.
fn file_digest(path: &Path) -> Result<String, String> {
    let file = fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut reader = BufReader::new(file);
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 1 << 20];
    loop {
        let read = reader
            .read(&mut buffer)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

/// Unpacks the game's source for `revision` from the local `.tar.gz` `archive` (one top folder,
/// like GitHub's), where the build looks for it before downloading it from upstream: a fork's
/// commits are not there. The folder records the archive's digest and the revision it is for, so
/// [`source_until`] uses it only for that revision, and only after the caller provided it.
pub fn seed_source(revision: &str, archive: &Path) -> Result<(), String> {
    let dir = root().join("source").join(revision);
    let digest = file_digest(archive)?;
    let pin = format!("local:{digest}");
    if made_under(&dir, &pin) {
        return Ok(());
    }
    let partial = root().join("source").join(format!(".{revision}.partial"));
    let _ = fs::remove_dir_all(&partial);
    fs::create_dir_all(&partial).map_err(|e| e.to_string())?;
    let file = fs::File::open(archive).map_err(|e| format!("{}: {e}", archive.display()))?;
    let unpacked = unpack_source(flate2::read::GzDecoder::new(file), &partial, &|| Ok(()));
    if let Err(error) = unpacked {
        let _ = fs::remove_dir_all(&partial);
        return Err(error);
    }
    let top = fs::read_dir(&partial)
        .map_err(|e| e.to_string())?
        .flatten()
        .map(|e| e.path())
        .find(|p| p.is_dir())
        .ok_or_else(|| String::from("The source archive is empty."))?;
    fs::write(top.join(".horizon-revision"), revision).map_err(|e| e.to_string())?;
    fs::write(top.join(LOCAL_SOURCE), format!("{digest}\n")).map_err(|e| e.to_string())?;
    fs::write(top.join(PIN), &pin).map_err(|e| e.to_string())?;
    let _ = fs::remove_dir_all(&dir);
    fs::rename(&top, &dir).map_err(|e| e.to_string())?;
    let _ = fs::remove_dir_all(&partial);
    Ok(())
}
