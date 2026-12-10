//! Read saved chunks without generation. Example:
//! cargo run --release -p horizon-client-lib --example saved_chunk_load_bench -- \
//!   /path/to/world --resources /path/to/26.3 --center 0 0 --radius 8 --threads 4 --repeat 3
extern crate horizon_client_lib as horizon_client;

use horizon_client::{
    assets::Assets,
    biome::Biomes,
    save::{LevelShape, SaveDir, SaveTables, load_stage_stats},
};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Instant,
};

type Error = Box<dyn std::error::Error>;

fn main() -> Result<(), Error> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let world = PathBuf::from(args.first().ok_or("expected world directory")?);
    let mut resources = std::env::var_os("HORIZON_TEST_RESOURCES").map(PathBuf::from);
    let (mut x, mut z, mut radius, mut threads, mut repeat) = (0i32, 0i32, 8i32, 1usize, 1usize);
    let mut i = 1;
    while i < args.len() {
        let value = |n: usize| args.get(i + n).ok_or("missing option value");
        match args[i].as_str() {
            "--center" => {
                x = value(1)?.parse()?;
                z = value(2)?.parse()?;
                i += 3;
            }
            "--radius" => {
                radius = value(1)?.parse()?;
                i += 2;
            }
            "--threads" => {
                threads = value(1)?.parse()?;
                i += 2;
            }
            "--repeat" => {
                repeat = value(1)?.parse()?;
                i += 2;
            }
            "--resources" => {
                resources = Some(PathBuf::from(value(1)?));
                i += 2;
            }
            _ => return Err(format!("unknown option {}", args[i]).into()),
        }
    }
    if !(0..=1024).contains(&radius) || threads == 0 || repeat == 0 {
        return Err("radius must be 0..=1024; threads and repeat must be positive".into());
    }
    let resources = resources.ok_or("provide --resources or HORIZON_TEST_RESOURCES")?;
    let assets = Assets::load(&resources)?;
    let biomes = Biomes::load_for_server(
        &horizon_assets::resource_source::ResourceRoot::directory(resources),
    )?;
    let folder = if world.join("region").is_dir() {
        world
    } else {
        horizon_client::save::dimension_dir(&world, "minecraft:overworld")
    };
    if !folder.join("region").is_dir() {
        return Err(format!("no region directory under {}", folder.display()).into());
    }
    let save = SaveDir::new(folder, LevelShape::OVERWORLD);
    let _ = save.tables.set(Arc::new(SaveTables::new(&assets)));
    let mut positions = Vec::new();
    for dz in -radius..=radius {
        for dx in -radius..=radius {
            positions.push((
                x.checked_add(dx).ok_or("x overflow")?,
                z.checked_add(dz).ok_or("z overflow")?,
            ));
        }
    }
    let tasks = positions
        .len()
        .checked_mul(repeat)
        .ok_or("too many requests")?;
    let next = AtomicUsize::new(0);
    let before = load_stage_stats::snapshot();
    let started = Instant::now();
    let (mut times, missing, errors) = std::thread::scope(|scope| {
        let mut workers = Vec::new();
        for _ in 0..threads.min(tasks) {
            let save = &save;
            let biomes = &biomes;
            let positions = &positions;
            let next = &next;
            let registry = assets.registry;
            workers.push(scope.spawn(move || {
                let (mut times, mut missing, mut errors) = (Vec::new(), 0usize, 0usize);
                loop {
                    let n = next.fetch_add(1, Ordering::Relaxed);
                    if n >= tasks {
                        break;
                    }
                    let (x, z) = positions[n % positions.len()];
                    let start = Instant::now();
                    match save.load_saved(x, z, registry, biomes) {
                        Ok(Some(_)) => times.push(start.elapsed().as_nanos() as u64),
                        Ok(None) => missing += 1,
                        Err(_) => errors += 1,
                    }
                }
                (times, missing, errors)
            }));
        }
        let (mut times, mut missing, mut errors) = (Vec::new(), 0, 0);
        for worker in workers {
            let (samples, absent, failed) = worker.join().expect("load worker panicked");
            times.extend(samples);
            missing += absent;
            errors += failed;
        }
        (times, missing, errors)
    });
    let elapsed = started.elapsed().as_secs_f64();
    let after = load_stage_stats::snapshot();
    times.sort_unstable();
    println!(
        "loaded={} missing={missing} errors={errors} elapsed={elapsed:.3}s chunks/s={:.2}",
        times.len(),
        times.len() as f64 / elapsed
    );
    if !times.is_empty() {
        let percentile = |n: usize| times[(times.len() * n).div_ceil(100) - 1] as f64 / 1e6;
        println!(
            "chunk ms p50={:.3} p95={:.3} p99={:.3}",
            percentile(50),
            percentile(95),
            percentile(99)
        );
    }
    for (name, a, b) in [
        ("lock_wait", before.lock_wait, after.lock_wait),
        ("read", before.read, after.read),
        ("decompress", before.decompress, after.decompress),
        ("nbt", before.nbt, after.nbt),
        ("upgrade", before.upgrade, after.upgrade),
        ("build", before.build, after.build),
    ] {
        let count = b.count.saturating_sub(a.count);
        let nanos = b.nanos.saturating_sub(a.nanos);
        println!(
            "{name}: count={count} mean_us={:.3}",
            if count == 0 {
                0.0
            } else {
                nanos as f64 / count as f64 / 1000.0
            }
        );
    }
    if errors != 0 {
        return Err("one or more chunk reads failed".into());
    }
    Ok(())
}
