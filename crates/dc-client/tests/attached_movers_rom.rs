//! CLI-1992, ROM-gated: the objects a door carries (its `Attachments`, the same list dc-dserver moves with it,
//! DSV-743) are drawn where the server's objects are. On every ROM world the client reads the same attachment names
//! as the server, and each linked model among them is a mover of the client's world models. Counts only.

use dc_client::objects::{attached_names, WorldModels};
use dc_sim::from_world::WorldFilter;
use dc_world::{ParseOptions, World};

#[test]
fn rom_door_attachments_move_on_the_client() {
    let rom = dc_rom::rom_or_skip!();
    let worlds = dc_rez::WorldArchive::open(&rom).expect("ROM worlds");
    let filter = WorldFilter::default();
    let mut worlds_with = 0;
    let mut linked = 0;
    for map in worlds.map_names() {
        let Ok(Some(data)) = worlds.read(&map) else {
            continue;
        };
        let Ok(world) = World::parse_with(&data, ParseOptions { render: false }) else {
            continue;
        };
        let server: std::collections::BTreeSet<Vec<u8>> =
            dc_dserver::world::mission_objects(&world)
                .door_attach
                .iter()
                .flat_map(|(_, l)| l.iter().map(|n| n.to_ascii_lowercase()))
                .collect();
        let client = attached_names(&world, &filter);
        assert_eq!(
            client, server,
            "the client and the server read the same attachments"
        );
        if client.is_empty() {
            continue;
        }
        worlds_with += 1;
        let m = WorldModels::of(&world, &filter, None);
        for model in &world.models {
            if client.contains(&model.name.to_ascii_lowercase())
                && world.object_named(model.name).is_some()
            {
                assert!(
                    m.moves_with_object(model.name),
                    "an attached model that does not move"
                );
                linked += 1;
            }
        }
    }
    println!("{worlds_with} worlds with attachments, {linked} attached linked models move");
    assert!(
        worlds_with > 0 && linked > 0,
        "no ROM world with door attachments"
    );
}
