//! DSV-742, ROM-gated: the world's light groups the server switches are the render light groups the client's lightmaps
//! carry. On every ROM world with light groups each group the server reads (the mission objects' light groups) has a
//! lightmap layer of the same name (without case), and switching it off takes its light out of those lightmaps
//! (the composed lightmap is darker, the base is what is left). Counts only; nothing of the ROM is printed but numbers.

use dc_render::{SceneMesh, SceneOptions, TextureTraits};
use dc_world::{ParseOptions, World};

#[test]
fn rom_server_light_groups_are_the_lightmap_layers() {
    let rom = dc_rom::rom_or_skip!();
    let worlds = dc_rez::WorldArchive::open(&rom).expect("ROM worlds");
    let mut checked = 0;
    for map in worlds.map_names() {
        let Ok(Some(data)) = worlds.read(&map) else {
            continue;
        };
        let Ok(world) = World::parse_with(&data, ParseOptions { render: true }) else {
            continue;
        };
        let lights = dc_dserver::world::mission_objects(&world).lights;
        if lights.is_empty() {
            continue;
        }
        let mesh = SceneMesh::build(&world, SceneOptions::default(), &mut |_| {
            TextureTraits::default()
        });
        let layered: Vec<_> = mesh
            .lightmaps
            .iter()
            .filter_map(|l| l.layers.as_deref())
            .collect();
        for g in &lights {
            let key = g.name.to_ascii_lowercase();
            let carriers: Vec<_> = layered
                .iter()
                .filter(|l| l.groups.iter().any(|(n, _)| *n == key))
                .collect();
            assert!(
                !carriers.is_empty(),
                "a light group without a lightmap layer"
            );
            let mut darker = 0usize;
            for l in &carriers {
                let on = l.compose(|_| true);
                let off = l.compose(|n| *n != key);
                assert!(off.iter().zip(&on).all(|(a, b)| a <= b));
                darker += off.iter().zip(&on).filter(|(a, b)| a < b).count();
            }
            assert!(darker > 0, "switching a group off darkens its lightmaps");
            println!(
                "world {}: a group on {} lightmaps, {darker} texel channels darker when off",
                checked,
                carriers.len()
            );
        }
        checked += 1;
    }
    assert!(checked > 0, "no ROM world with light groups");
}
