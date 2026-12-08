//! The composer without its render section (the game server and the bot program, which never draw) on every world
//! of the user's ROM: each world placed as the one piece of a made-up map, in two kinds of placement taken in turn
//! (a whole play area kept with the sky; or a smaller region with a cut, a fill floor, raised light and no
//! blockers, which runs the clipping, the fill and the light paths). For each, the world without its render
//! section is the full world's bytes up to the render section, byte for byte, then an empty render section; the
//! length it reports is the full world's; the statistics are the same. Skipped unless CA_ROM names a client folder.
//! Counts only; nothing of the ROM is printed or kept.

use dc_world::compose::{self, fixture, ComposeOptions};
use dc_world::synth;
use dc_world::{Header, World};

/// The world without its render section against the full world (see the module comment).
fn assert_lean_matches_full(
    map: &[u8],
    read: &mut compose::RomRead<'_>,
    size: &mut compose::TexSize<'_>,
    what: &str,
) {
    let full = compose::compose_with_options(map, read, size, ComposeOptions { render: true })
        .expect("compose")
        .expect("pieces");
    let lean = compose::compose_with_options(map, read, size, ComposeOptions { render: false })
        .expect("compose without render")
        .expect("pieces");
    assert_eq!(full.full_len, full.bytes.len(), "{what}: full length");
    assert_eq!(
        lean.full_len,
        full.bytes.len(),
        "{what}: the length reported without the render section"
    );
    assert_eq!(lean.stats, full.stats, "{what}: statistics");
    let at = Header::parse(&full.bytes).expect("header").render_at as usize;
    assert_eq!(
        Header::parse(&lean.bytes).expect("header").render_at as usize,
        at,
        "{what}: render offset"
    );
    assert!(
        lean.bytes[..at] == full.bytes[..at],
        "{what}: the bytes before the render section differ"
    );
    assert_eq!(
        &lean.bytes[at..],
        &[0u8; synth::EMPTY_RENDER_LEN][..],
        "{what}: an empty render section"
    );
    let w = World::parse(&lean.bytes).expect("the world without its render section parses");
    w.check_layout().expect("and tiles");
}

#[test]
fn every_rom_world_composes_without_its_render_section_to_the_same_bytes() {
    let Ok(rom) = dc_rez::dc_rom::resolve_rom() else {
        eprintln!("CA_ROM not set: skipped");
        return;
    };
    let vfs = dc_rez::RezVfs::new(&rom);
    let mut worlds: Vec<String> = vfs
        .list_entries("WORLDS.rez")
        .expect("world archive")
        .into_iter()
        .map(|e| e.0)
        .filter(|p| p.to_ascii_uppercase().ends_with(".DAT"))
        .collect();
    worlds.sort();
    let mut read = compose::rom_reader(&vfs);
    let mut size = compose::rom_texture_size(&vfs);
    let mut checked = 0;
    for (k, path) in worlds.iter().enumerate() {
        let bytes = read(path).expect("read world");
        let Some(map) = fixture::rom_piece_map(path, &bytes, k) else {
            continue;
        };
        drop(bytes);
        assert_lean_matches_full(&map, &mut read, &mut size, &format!("world {k}"));
        checked += 1;
    }
    assert!(checked > 0, "no world composed");
    eprintln!(
        "{checked} ROM worlds compose without their render section to the full world's bytes"
    );
}
