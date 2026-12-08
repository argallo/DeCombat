//! What a world load costs the game server and the bot program: time to loaded, the peak of live heap bytes during the
//! load and the bytes still held after it (a counting global allocator; one test, so nothing else allocates beside
//! it). Ignored by default; run in release with the user's ROM (`CA_ROM`):
//!
//! ```text
//! cargo test --release -p dc-dserver --test world_load_peak -- --ignored --nocapture
//! ```
//!
//! (a) the largest world of the ROM's world archive, loaded the way each program loads a ROM world;
//! (b) a map built from pieces of the ROM's worlds when `DC_LOAD_BENCH_MAP` names its file (for example the
//!     `examples/mapkit/rom_atlas.lua` layout built with dc-mapkit), loaded the way each program loads a community
//!     map: composed from the ROM, then parsed.
//! Prints sizes and counts only; nothing of the ROM is printed or kept.

use std::alloc::{GlobalAlloc, Layout, System};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

struct Counting;

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let p = unsafe { System.alloc(layout) };
        if !p.is_null() {
            let now = LIVE.fetch_add(layout.size(), Ordering::Relaxed) + layout.size();
            PEAK.fetch_max(now, Ordering::Relaxed);
        }
        p
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) };
        LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let p = unsafe { System.realloc(ptr, layout, new_size) };
        if !p.is_null() {
            if new_size >= layout.size() {
                let grow = new_size - layout.size();
                // a moving realloc holds both blocks for a moment
                let now = LIVE.fetch_add(grow, Ordering::Relaxed) + grow;
                PEAK.fetch_max(
                    now + layout.size().min(new_size) * (p != ptr) as usize,
                    Ordering::Relaxed,
                );
            } else {
                LIVE.fetch_sub(layout.size() - new_size, Ordering::Relaxed);
            }
        }
        p
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

const MB: f64 = 1024.0 * 1024.0;

/// Runs `f`, returning its value with (seconds, peak live bytes over the start, live bytes over the start after).
fn measure<T>(f: impl FnOnce() -> T) -> (T, f64, usize, usize) {
    let base = LIVE.load(Ordering::Relaxed);
    PEAK.store(base, Ordering::Relaxed);
    let t = Instant::now();
    let v = f();
    let secs = t.elapsed().as_secs_f64();
    let peak = PEAK.load(Ordering::Relaxed).saturating_sub(base);
    let after = LIVE.load(Ordering::Relaxed).saturating_sub(base);
    (v, secs, peak, after)
}

fn row(what: &str, secs: f64, peak: usize, steady: usize) {
    println!(
        "{what:<40} {secs:>7.2} s   peak {:>8.1} MB   steady {:>7.1} MB",
        peak as f64 / MB,
        steady as f64 / MB
    );
}

#[test]
#[ignore]
fn world_load_time_and_memory() {
    let Ok(rom) = dc_rez::dc_rom::resolve_rom() else {
        eprintln!("CA_ROM not set: skipped");
        return;
    };
    // (a) the largest ROM world
    let arch =
        dc_rez::RezArchive::open(&rom.join("Game").join("WORLDS.rez")).expect("world archive");
    let largest = arch
        .entries()
        .iter()
        .filter(|e| e.0.to_ascii_uppercase().ends_with(".DAT"))
        .max_by_key(|e| e.2)
        .map(|e| e.0.clone())
        .expect("a world");
    drop(arch);
    let (info, secs, peak, steady) = measure(|| {
        dc_dserver::world::load_from_rom(&rom, &largest, dc_dserver::world::NameForm::Listed, None)
            .expect("server load")
    });
    println!("(a) largest ROM world: {} bytes", info.size);
    row("server, ROM world", secs, peak, steady);
    drop(info);
    let (w, secs, peak, steady) = measure(|| {
        dc_botclient::romworld::RomWorlds::open(&rom)
            .expect("bot archive")
            .load(&largest)
            .expect("bot load")
    });
    row("bot, ROM world", secs, peak, steady);
    drop(w);

    // (b) a composed map
    let Some(map) = std::env::var_os("DC_LOAD_BENCH_MAP") else {
        eprintln!("DC_LOAD_BENCH_MAP not set: the composed map is skipped");
        return;
    };
    let map = Path::new(&map);
    let file_len = std::fs::metadata(map).map(|m| m.len()).unwrap_or(0);
    // the compose step alone, as both programs run it
    let (bytes, secs, peak, _) = measure(|| {
        let data = std::fs::read(map).expect("map file");
        let vfs = dc_rez::RezVfs::new(&rom);
        dc_world::compose::compose_with_rom(data, Some(&vfs)).expect("compose")
    });
    println!(
        "(b) composed map: file {file_len} bytes, composed {} bytes",
        bytes.len()
    );
    row("compose step alone (the client's)", secs, peak, bytes.len());
    drop(bytes);
    let (lean, secs, peak, _) = measure(|| {
        let data = std::fs::read(map).expect("map file");
        let vfs = dc_rez::RezVfs::new(&rom);
        dc_world::compose::compose_with_rom_options(
            data,
            Some(&vfs),
            dc_world::compose::ComposeOptions { render: false },
        )
        .expect("compose")
    });
    println!("    without the render section: {} bytes", lean.bytes.len());
    row(
        "compose step, no render section",
        secs,
        peak,
        lean.bytes.len(),
    );
    let (info, secs, peak, steady) = measure(|| {
        dc_dserver::world::world_from_bytes(&lean.bytes, "bench", "bench").expect("parse")
    });
    row("server parse + scene of those bytes", secs, peak, steady);
    drop(info);
    let (w, secs, peak, steady) =
        measure(|| dc_botclient::romworld::world_from_bytes("bench", &lean.bytes).expect("parse"));
    row("bot parse + collision of those bytes", secs, peak, steady);
    drop(w);
    drop(lean);
    let (info, secs, peak, steady) = measure(|| {
        dc_dserver::world::load_from_file_with_rom(map, "bench", Some(&rom)).expect("server load")
    });
    println!("    server world size {} bytes", info.size);
    row("server, composed map", secs, peak, steady);
    drop(info);
    let (w, secs, peak, steady) =
        measure(|| dc_botclient::romworld::load_world_file(map, Some(&rom)).expect("bot load"));
    println!("    bot world size {} bytes", w.size);
    row("bot, composed map", secs, peak, steady);
    drop(w);
}
