//! Synthetic renders of the self-lit mask on world models (DC_DEFAULTS.md CLI-1999): on a world model's lightmapped
//! section whose texture carries DTX flag 0x1, the texels inside the alpha mask are drawn as the unlit texture and the
//! texels outside it lit as before, so that two models sharing one picture (a sign whose lit word is told only by the
//! mask) look different. Everything is invented here; nothing comes from the ROM. Skips cleanly when no adapter
//! exists.

use dc_render::*;
use glam::Vec3;

const W: u32 = 64;
const H: u32 = 48;

fn context() -> Option<GpuContext> {
    match GpuContext::headless(AdapterChoice::Auto) {
        Ok(c) => Some(c),
        Err(e) => {
            println!("skipped: {e}");
            None
        }
    }
}

fn camera() -> Camera {
    let fx = 90f32.to_radians();
    Camera::looking(Vec3::ZERO, 0.0, 0.0, fx, fov_y_for(fx, W, H))
}

fn quad(mesh: &mut SceneMesh, z: f32) -> u32 {
    let first = mesh.indices.len() as u32;
    let base = mesh.vertices.len() as u32;
    let s = z * 4.0;
    for (p, uv) in [
        ([-s, -s, z], [0.0, 1.0]),
        ([-s, s, z], [0.0, 0.0]),
        ([s, s, z], [1.0, 0.0]),
        ([s, -s, z], [1.0, 1.0]),
    ] {
        mesh.vertices.push(GpuVertex {
            pos: p,
            colour: [255; 4],
            uv0: uv,
            uv1: uv,
        });
    }
    mesh.indices
        .extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    first
}

fn batch(bucket: u8, first: u32, tex0: Option<u32>, lightmap: Option<u32>) -> Batch {
    Batch {
        bucket,
        pass: PassKind::of_bucket(bucket).unwrap(),
        tex0,
        tex1: None,
        lightmap,
        first_index: first,
        index_count: 6,
    }
}

/// The centre pixel of a lightmapped wall (lightmap grey 64) painted with a white texture of alpha `alpha`, built
/// into a world model or into the level, with or without the texture marked as a self-lit mask.
fn centre(ctx: &GpuContext, alpha: u8, model: bool, self_lit: bool) -> [u8; 4] {
    let r = WorldRenderer::new(ctx, OFFSCREEN_FORMAT, RenderSettings::default());
    let mut mesh = SceneMesh {
        textures: vec![b"sign".to_vec()],
        ..SceneMesh::default()
    };
    mesh.lightmaps.push(LightmapImage {
        width: 2,
        height: 2,
        rgba: [64u8, 64, 64, 255].repeat(4),
        layers: None,
    });
    let a = quad(&mut mesh, 50.0);
    let b = quad(&mut mesh, 50.0);
    mesh.batches.push(batch(14, a, None, Some(0)));
    mesh.batches.push(batch(15, b, Some(0), None));
    if model {
        mesh.models.push(SceneModel {
            name: b"sign_model".to_vec(),
            first_index: a,
            end_index: b + 6,
        });
    }
    if self_lit {
        mesh.self_lit_textures.insert(0);
    }
    let tex = |_: &[u8]| Some(TextureImage::rgba(2, 2, [255u8, 255, 255, alpha].repeat(4)));
    let scene = r.upload(ctx, &mesh, &mut { tex });
    let (img, _) = r
        .render_frame_offscreen(
            ctx,
            &scene,
            &camera(),
            &FrameOptions::opaque_only(),
            &[],
            W,
            H,
        )
        .unwrap();
    img.pixel(W / 2, H / 2)
}

#[test]
fn a_world_models_masked_texels_are_drawn_unlit_and_the_rest_lit() {
    let Some(ctx) = context() else {
        return;
    };
    // lit: 2 x 64 x white = 128; inside the mask the unlit white texture, 255
    let inside = centre(&ctx, 255, true, true);
    let outside = centre(&ctx, 0, true, true);
    let half = centre(&ctx, 128, true, true);
    assert!(inside[0] >= 250, "{inside:?}");
    assert!((outside[0] as i32 - 128).abs() <= 3, "{outside:?}");
    // blended by the alpha: half way between
    assert!((half[0] as i32 - 192).abs() <= 4, "{half:?}");
}

#[test]
fn the_level_and_unmarked_textures_stay_lit_whatever_their_alpha() {
    let Some(ctx) = context() else {
        return;
    };
    // the level's sections are never restored, nor a world model's texture without the flag
    assert!((centre(&ctx, 255, false, true)[0] as i32 - 128).abs() <= 3);
    assert!((centre(&ctx, 255, true, false)[0] as i32 - 128).abs() <= 3);
}
