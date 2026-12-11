//! The game server and the bot program load a map built from pieces of the ROM's worlds without the render section
//! (they never draw): what each keeps of the world is what it kept when it parsed the full composed world. Every
//! world of the user's ROM is placed as the one piece of a made-up map (`compose::fixture::rom_piece_map`, two kinds
//! of placement in turn), written to a file, and loaded both ways. The one deliberate difference: the digest that
//! names the world is the map file's (the full composed bytes are not held), so the old side gets it set alike; the
//! size stays the full composed world's. Skipped unless CA_ROM names a client folder. Counts only; nothing of the
//! ROM is printed or kept (the map files go to the system temp folder and are removed).

use dc_world::compose::{self, fixture};

#[test]
fn a_composed_map_loads_without_its_render_section_to_the_same_world() {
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
    let dir = std::env::temp_dir().join(format!("dc_world_load_lean_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut checked = 0;
    for (k, path) in worlds.iter().enumerate() {
        let bytes = read(path).expect("read world");
        let Some(map) = fixture::rom_piece_map(path, &bytes, k) else {
            continue;
        };
        // the ROM world itself: the shot trace and the surface probe share their models, as built apart
        let info = dc_dserver::world::world_from_bytes(&bytes, "x", "x").expect("server parse");
        let w =
            dc_world::World::parse_with(&bytes, dc_world::ParseOptions { render: false }).unwrap();
        assert!(
            info.trace.as_deref() == dc_dserver::world::trace_world(&w).as_ref(),
            "world {k}: trace"
        );
        assert!(
            info.surfaces.as_deref() == dc_dserver::surface::SurfaceProbe::from_world(&w).as_ref(),
            "world {k}: surfaces"
        );
        drop((info, w));
        drop(bytes);
        let file = dir.join("piece_map.dat");
        std::fs::write(&file, &map).unwrap();
        let file_sha = dc_rez::dc_rom::sha256_hex(&map);
        let full = compose::compose_with_rom(map, Some(&vfs)).expect("full compose");

        // the game server
        let new = dc_dserver::world::load_from_file_with_rom(&file, "maps/x.dat", Some(&rom))
            .expect("server load");
        let mut old = dc_dserver::world::world_from_bytes(&full, "maps/x.dat", "piece_map")
            .expect("server parse of the full world");
        dc_dserver::evars::resolve_names(&mut old.world_vars, &rom);
        old.client_vars = dc_dserver::clientvars::resolve(&rom);
        old.lightmap_factor_name = dc_dserver::evars::lightmap_factor_name(&rom);
        assert_eq!(
            old.size as usize,
            full.len(),
            "world {k}: the size is the full world's"
        );
        old.sha256 = file_sha.clone();
        assert!(new == old, "world {k}: the server's world differs");
        let w =
            dc_world::World::parse_with(&full, dc_world::ParseOptions { render: false }).unwrap();
        assert!(
            new.trace.as_deref() == dc_dserver::world::trace_world(&w).as_ref(),
            "world {k}: trace"
        );
        assert!(
            new.surfaces.as_deref() == dc_dserver::surface::SurfaceProbe::from_world(&w).as_ref(),
            "world {k}: surfaces"
        );
        drop(w);

        // the bot program
        let new = dc_botclient::romworld::load_world_file(&file, Some(&rom)).expect("bot load");
        let old = dc_botclient::romworld::world_from_bytes(&file.display().to_string(), &full)
            .expect("bot parse of the full world");
        assert_eq!(new.listed, old.listed);
        assert_eq!(new.size, old.size, "world {k}: bot size");
        assert_eq!(new.sha16, file_sha[..16], "world {k}: bot digest");
        assert_eq!(new.extents, old.extents, "world {k}: extents");
        assert!(new.collision == old.collision, "world {k}: collision");
        assert!(new.full == old.full, "world {k}: full collision");
        assert!(new.ladders == old.ladders, "world {k}: ladders");
        assert_eq!(new.player_spawns, old.player_spawns);
        assert_eq!(new.spawn_points, old.spawn_points);
        assert_eq!(new.linked, old.linked);
        assert_eq!(new.solid, old.solid);
        assert!(
            new.kill_volumes == old.kill_volumes,
            "world {k}: kill volumes"
        );
        assert!(new.hazard_volumes == old.hazard_volumes);
        assert!(new.hazard_named == old.hazard_named);
        assert_eq!(new.hazard_gas, old.hazard_gas);
        assert_eq!(new.hazard_off, old.hazard_off);
        assert_eq!(new.infected, old.infected);
        assert!(new.scripts == old.scripts, "world {k}: start scripts");
        checked += 1;
    }
    let _ = std::fs::remove_dir_all(&dir);
    assert!(checked > 0, "no world loaded");
    eprintln!("{checked} composed maps load alike without their render section (server and bot)");
}
