//! ROM-gated census (skipped without CA_ROM): every trail key (effect type 11) of the ROM effect file becomes a trail
//! key with the values FMT_SPR_LTC_FX §6.4.2 counts. Only counts appear here; names are never printed.
// SPEC: FMT_SPR_LTC_FX.md §6.4.2 (the ROM column)
// OBSERVED: ROM effect file (134 trail keys)

use dc_client::fx::{EffectKey, EffectLibrary, FxEvent, FxRunner, FxTables, KeyKind, TextureStore};
use dc_fx_data::fxf::FxfFile;
use dc_fx_data::FxType;
use dc_rez::RezArchive;
use std::collections::BTreeMap;

fn effect_file(rom: &std::path::Path) -> Vec<u8> {
    let mut rez: Vec<_> = std::fs::read_dir(rom.join("Game"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("rez")))
        .collect();
    rez.sort();
    for p in &rez {
        let a = RezArchive::open(p).unwrap();
        for (name, pos, size) in a.entries() {
            if name.to_ascii_lowercase().ends_with(".fxf") {
                return a.read_raw(*pos, *size).unwrap();
            }
        }
    }
    panic!("the ROM has an effect file");
}

fn tally<T: Ord>(m: &mut BTreeMap<T, usize>, k: T) {
    *m.entry(k).or_default() += 1;
}

#[test]
fn rom_every_trail_key_parses_with_the_counted_values() {
    let Some(rom) = dc_rom::test_rom() else {
        println!("skipped: CA_ROM unset");
        return;
    };
    let f = FxfFile::parse(&effect_file(&rom)).unwrap();
    let (mut keys, mut trails, mut images) = (0, 0, 0);
    let (mut cap, mut taper, mut mix, mut tint, mut cutoff, mut raster, mut facing) =
        Default::default();
    let mut width = BTreeMap::new();
    for g in &f.groups {
        for k in &g.keys {
            if k.effect_type != Some(FxType::Trail) {
                continue;
            }
            keys += 1;
            let Some(KeyKind::Trail(t)) = EffectKey::of(k).map(|e| e.kind) else {
                continue;
            };
            trails += 1;
            images += t.image.is_some() as usize;
            tally(&mut cap, t.point_cap);
            tally(&mut taper, t.taper);
            tally(&mut mix, t.mix);
            tally(&mut tint, t.tint);
            tally(&mut cutoff, t.cutoff);
            tally(&mut raster, t.raster);
            tally(&mut facing, t.facing);
            tally(&mut width, (t.half_width * 10.0) as i32);
        }
    }
    assert_eq!((keys, trails, images), (134, 134, 134));
    let m = |v: &[(i32, usize)]| v.iter().copied().collect::<BTreeMap<i32, usize>>();
    assert_eq!(cap, [(10u32, 16), (25, 8), (50, 108), (100, 2)].into());
    assert_eq!(taper, m(&[(0, 36), (1, 6), (3, 92)]));
    assert_eq!(mix, m(&[(1, 134)]));
    assert_eq!(tint, m(&[(1, 134)]));
    assert_eq!(cutoff, m(&[(0, 134)]));
    assert_eq!(raster, m(&[(1, 134)]));
    assert_eq!(facing, m(&[(0, 134)]));
    assert_eq!(width.len(), 11);
    assert_eq!(width.get(&20), Some(&48));
}

/// A thrown round whose flight group holds a trail key draws a ribbon behind the object: two triangles per pair of
/// points, every corner within the flown path's reach, the newest points at the object. Counts only.
// SPEC: FMT_SPR_LTC_FX.md §6.4.4, §6.4.5
#[test]
fn rom_a_thrown_rounds_trail_follows_its_flight() {
    let Some(rom) = dc_rom::test_rom() else {
        println!("skipped: CA_ROM unset");
        return;
    };
    let tables = FxTables::open(&rom);
    let library = EffectLibrary::open(&rom);
    let has_trail = |n: &str| {
        library
            .get(n)
            .is_some_and(|g| g.keys.iter().any(|k| matches!(k.kind, KeyKind::Trail(_))))
    };
    let rounds: Vec<u16> = tables
        .ammo
        .keys()
        .copied()
        .filter(|&id| {
            tables
                .projectile(id)
                .and_then(|p| p.fx.as_deref())
                .is_some_and(has_trail)
        })
        .collect();
    assert!(!rounds.is_empty(), "a round flies with a trail group");
    let cam = dc_render::Camera::looking(glam::Vec3::new(400.0, 300.0, -900.0), 0.0, 0.0, 1.5, 1.2);
    for &ammo in &rounds {
        let mut fx = FxRunner::new(tables.clone(), library.clone(), TextureStore::default());
        let mut most = 0;
        // 1 s of flight at 800 units/s along +x, one frame each 16 ms
        for t in (0..=1000u32).step_by(16) {
            let x = 0.8 * t as f32;
            fx.feed(
                t,
                &[FxEvent::Thrown {
                    obj: 77,
                    ammo,
                    pos: [x, 100.0, 0.0],
                    rot: [0.0, 0.0, 0.0, 1.0],
                }],
                None,
            );
            let d = fx.draw(t, &cam, None);
            for s in &d.world_strips {
                assert_eq!(s.corners.len() % 6, 0, "ammo {ammo}");
                for c in &s.corners {
                    assert!(
                        c.pos.x > -600.0 && c.pos.x < x + 600.0,
                        "ammo {ammo}: {:?}",
                        c.pos
                    );
                }
                most = most.max(s.corners.len() / 6);
            }
        }
        assert!(most >= 2, "ammo {ammo}: the trail drew {most} pairs");
    }
}
