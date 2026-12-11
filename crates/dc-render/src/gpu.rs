//! wgpu side: adapter selection (headless first), the world pipelines, scene upload, the frame and the
//! read-back to RGBA8.

use crate::bucket::{PassKind, RenderSettings};
use crate::camera::{
    box_outside, frustum_planes, Camera, PlayerViewSettings, PLAYER_VIEW_DEPTH_RANGE,
    WORLD_DEPTH_RANGE,
};
use crate::fog::Fog;
use crate::model::ModelFiles;
use crate::model_gpu::{ModelInstance, ModelLook, ModelPipelines};
use crate::scene::{Batch, SceneMesh};
use crate::sky::{portal_screen_rect, sky_camera, SkySettings};
use crate::texture::TextureImage;
use crate::vertex::GpuVertex;
use bytemuck::{Pod, Zeroable};
use glam::{Affine3A, Mat4, Vec3};
use std::collections::HashMap;
use std::fmt;
use std::path::Path;
use std::time::Instant;

const WORLD_WGSL: &str = include_str!("shaders/world.wgsl");

/// Colour the frame is cleared to. The sky pass is not drawn yet (RENDER_2009.md §5.3), so this shows behind
/// sky portals. A viewer choice, not a 2009 value.
pub const CLEAR_COLOUR: [f64; 4] = [0.18, 0.2, 0.24, 1.0];

/// Depth buffer format.
// SPEC: RENDER_2009.md §2.2 (DeCombat: Depth32Float; reversed-Z is not used because of the [0,1] split)
pub(crate) const ZBUF_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;

/// Offscreen colour format (8 bits per channel, no sRGB conversion: the 2009 fixed-function blending works on
/// the stored values, so the frame stays in that space).
// SPEC: RENDER_2009.md §2.1 (DeCombat: the 32-bit back buffer; Bgra8Unorm for a window, Rgba8Unorm offscreen)
pub const OFFSCREEN_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

/// Flush the upload staging memory after this many bytes (keeps the 32-bit build inside its address space).
const UPLOAD_FLUSH_BYTES: u64 = 48 << 20;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RenderError {
    NoAdapter(String),
    Device(String),
    Readback(String),
    Image(String),
}

impl fmt::Display for RenderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RenderError::NoAdapter(s) => write!(f, "no usable graphics adapter: {s}"),
            RenderError::Device(s) => write!(f, "device request failed: {s}"),
            RenderError::Readback(s) => write!(f, "frame read-back failed: {s}"),
            RenderError::Image(s) => write!(f, "image write failed: {s}"),
        }
    }
}

impl std::error::Error for RenderError {}

/// Which adapter to ask for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdapterChoice {
    /// The default backends, then DX12, then Vulkan, then the software fallback adapter.
    Auto,
    /// Only these backends (hardware or software, whatever the backend offers first).
    Backends(wgpu::Backends),
    /// Only the software fallback adapter (WARP on Windows).
    Fallback,
}

/// Result of one adapter probe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdapterProbe {
    pub attempt: &'static str,
    /// `name (backend, device type)` or the error text.
    pub result: Result<String, String>,
}

fn describe(info: &wgpu::AdapterInfo) -> String {
    format!("{} ({:?}, {:?})", info.name, info.backend, info.device_type)
}

/// `WGPU_BACKEND` (wgpu's comma list, e.g. `dx12`), when set and non-empty, narrows every attempt to those backends;
/// the 32-bit Windows CI lane uses it to keep wgpu off the runner's Vulkan loader.
fn instance_for(backends: wgpu::Backends) -> wgpu::Instance {
    let backends = match wgpu::Backends::from_env().filter(|b| !b.is_empty()) {
        Some(only) => backends & only,
        None => backends,
    };
    wgpu::Instance::new(&wgpu::InstanceDescriptor {
        backends,
        ..Default::default()
    })
}

/// Whether an attempt takes an adapter of `kind`: an attempt that does not ask for the software fallback takes only
/// a hardware adapter (CLI-1931). wgpu's adapter request without `force_fallback_adapter` still returns a software
/// adapter (WARP on DX12, `DeviceType::Cpu`) when the backend has no hardware one, e.g. a DX12 driver wgpu does not
/// expose; the game then ran on WARP instead of going on to the next backend.
// ORIGINAL: CLI-1931 (wgpu 25 docs: RequestAdapterOptions::force_fallback_adapter, DeviceType::Cpu); no 2009 behaviour
fn takes_adapter(kind: wgpu::DeviceType, fallback: bool) -> bool {
    fallback || kind != wgpu::DeviceType::Cpu
}

fn request(
    instance: &wgpu::Instance,
    fallback: bool,
    surface: Option<&wgpu::Surface<'_>>,
) -> Result<wgpu::Adapter, String> {
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        force_fallback_adapter: fallback,
        compatible_surface: surface,
    }))
    .map_err(|e| e.to_string())?;
    let info = adapter.get_info();
    if !takes_adapter(info.device_type, fallback) {
        return Err(format!("only a software adapter: {}", describe(&info)));
    }
    Ok(adapter)
}

/// The attempts of a headless [`AdapterChoice`], in order: `Backends` tries their hardware adapter, then their
/// software adapter (what one wgpu request on those backends returned before CLI-1931).
fn headless_attempts(choice: AdapterChoice) -> Vec<(&'static str, wgpu::Backends, bool)> {
    match choice {
        AdapterChoice::Auto => auto_attempts().to_vec(),
        AdapterChoice::Backends(b) => vec![
            ("requested backends", b, false),
            ("requested backends, software", b, true),
        ],
        AdapterChoice::Fallback => vec![("software fallback", wgpu::Backends::all(), true)],
    }
}

/// The first attempt `run` builds a context with; every failure (no adapter, or a device request the adapter
/// refused) goes on to the next attempt (CLI-1931: a refused device ended the search before). `Err` joins the
/// failures in attempt order.
fn first_working<T>(
    attempts: &[(&'static str, wgpu::Backends, bool)],
    mut run: impl FnMut(wgpu::Backends, bool) -> Result<T, String>,
) -> Result<T, String> {
    let mut errors = Vec::new();
    for &(name, backends, fallback) in attempts {
        match run(backends, fallback) {
            Ok(t) => return Ok(t),
            Err(e) => errors.push(format!("{name}: {e}")),
        }
    }
    Err(errors.join("; "))
}

/// The attempts of [`AdapterChoice::Auto`], in order.
fn auto_attempts() -> [(&'static str, wgpu::Backends, bool); 4] {
    [
        ("default backends", wgpu::Backends::PRIMARY, false),
        ("dx12", wgpu::Backends::DX12, false),
        ("vulkan", wgpu::Backends::VULKAN, false),
        ("software fallback", wgpu::Backends::all(), true),
    ]
}

/// Tries every attempt of [`AdapterChoice::Auto`] and reports what each finds (no device is created).
pub fn probe_adapters() -> Vec<AdapterProbe> {
    auto_attempts()
        .iter()
        .map(|&(attempt, backends, fallback)| AdapterProbe {
            attempt,
            result: request(&instance_for(backends), fallback, None)
                .map(|a| describe(&a.get_info())),
        })
        .collect()
}

/// Whether `adapter` offers (and every [`GpuContext`] on it therefore requests) the adapter-specific texture format
/// features, which let a device use the adapter's own per-format sample counts beyond the guaranteed 1 and 4.
pub(crate) fn adapter_specific_formats(adapter: &wgpu::Adapter) -> bool {
    adapter
        .features()
        .contains(wgpu::Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES)
}

/// The `desired_maximum_frame_latency` of a window surface on `backend`.
///
/// iPadOS: two drawables in flight (one held the present to every other 120 Hz blank, CLI-1604).
/// DX12 (dx12-perf): 2. wgpu's DX12 swapchain waits in `get_current_texture` on DXGI's frame-latency waitable
/// object, which with a latency of 1 is signalled only once the previous frame has been presented, so the CPU never
/// records a frame while the GPU still renders the one before (measured headless as one frame in flight against
/// none: +0.9 ms per frame at 2560x1440). Vulkan's acquire with latency 1 (two images) waits only for the frame
/// before the previous one, so DX12 at 2 (three buffers) is the same overlap Vulkan already has, not a deeper queue.
/// Everything else: 1.
// ORIGINAL: dx12-perf (wgpu 25 docs: SurfaceConfiguration::desired_maximum_frame_latency; Microsoft docs:
// IDXGISwapChain2::SetMaximumFrameLatency, GetFrameLatencyWaitableObject); no 2009 behaviour
pub fn frame_latency_for(backend: wgpu::Backend) -> u32 {
    if cfg!(target_os = "ios") || backend == wgpu::Backend::Dx12 {
        2
    } else {
        1
    }
}

/// Device and queue on one adapter.
pub struct GpuContext {
    pub instance: wgpu::Instance,
    pub adapter: wgpu::Adapter,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub info: wgpu::AdapterInfo,
}

impl fmt::Debug for GpuContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GpuContext")
            .field("adapter", &describe(&self.info))
            .finish()
    }
}

impl GpuContext {
    /// A headless device (no surface).
    pub fn headless(choice: AdapterChoice) -> Result<GpuContext, RenderError> {
        first_working(&headless_attempts(choice), |backends, fallback| {
            let instance = instance_for(backends);
            let adapter = request(&instance, fallback, None)?;
            GpuContext::with_adapter(instance, adapter).map_err(|e| e.to_string())
        })
        .map_err(RenderError::NoAdapter)
    }

    /// A device for an adapter that can present to `surface` (window mode): a hardware adapter, else the software
    /// fallback adapter.
    pub fn for_surface(
        instance: wgpu::Instance,
        surface: &wgpu::Surface<'_>,
    ) -> Result<GpuContext, RenderError> {
        GpuContext::for_surface_with(instance, surface, true)
    }

    /// [`GpuContext::for_surface`], with the software fallback adapter only when `software` (CLI-1931: a saved
    /// renderer's first attempt takes no software adapter, so the window goes on to the other backends instead).
    pub fn for_surface_with(
        instance: wgpu::Instance,
        surface: &wgpu::Surface<'_>,
        software: bool,
    ) -> Result<GpuContext, RenderError> {
        let adapter = match request(&instance, false, Some(surface)) {
            Err(e) if software => request(&instance, true, Some(surface))
                .map_err(|e2| format!("{e}; software fallback: {e2}")),
            r => r,
        }
        .map_err(RenderError::NoAdapter)?;
        GpuContext::with_adapter(instance, adapter)
    }

    fn with_adapter(
        instance: wgpu::Instance,
        adapter: wgpu::Adapter,
    ) -> Result<GpuContext, RenderError> {
        let info = adapter.get_info();
        // perf-g1: the profiler's per-pass GPU timestamps ask for the one optional feature they need (only when the
        // profiler wants them and the adapter has it; otherwise no optional features, as before)
        let timed = crate::perf::timestamps_wanted()
            && adapter.features().contains(wgpu::Features::TIMESTAMP_QUERY);
        let mut required_features = if timed {
            wgpu::Features::TIMESTAMP_QUERY
        } else {
            wgpu::Features::empty()
        };
        // CLI-1593: the adapter's own per-format sample counts (2x and 8x MSAA where the device has them; without
        // this feature wgpu accepts only the WebGPU-guaranteed 1 and 4 samples whatever the adapter reports), asked
        // for only when the adapter has it. Validation scope only: it changes no pixel. `supported_msaa` applies the
        // same rule, so it never names a count the device would refuse.
        if adapter_specific_formats(&adapter) {
            required_features |= wgpu::Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES;
        }
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("dc-render device"),
            required_features,
            required_limits: wgpu::Limits::downlevel_defaults().using_resolution(adapter.limits()),
            memory_hints: wgpu::MemoryHints::MemoryUsage,
            trace: wgpu::Trace::Off,
        }))
        .map_err(|e| RenderError::Device(e.to_string()))?;
        if timed {
            crate::perf::install_timer(&device, &queue);
        }
        // CLI-1933: the slow-pipeline line of this thread names the backend
        crate::warm::set_thread_backend(info.backend);
        Ok(GpuContext {
            instance,
            adapter,
            device,
            queue,
            info,
        })
    }

    pub fn describe(&self) -> String {
        describe(&self.info)
    }

    fn wait(&self) {
        let _ = self.device.poll(wgpu::PollType::Wait);
    }
}

/// Per-frame uniforms (layout shared with `world.wgsl`).
#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct FrameUniform {
    clip_from_world: [[f32; 4]; 4],
    params: [f32; 4],
    lm_factor: [f32; 4],
    /// Linear fog `[far, 1 / (far - near), on, 0]` and its colour (RENDER_2009.md §3.3).
    fog: [f32; 4],
    fog_colour: [f32; 4],
}

/// Per-material uniforms (layout shared with `world.wgsl`).
#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct MaterialUniform {
    alpha: [f32; 4],
}

fn unpack_argb(c: u32) -> [f32; 4] {
    [
        ((c >> 16) & 0xff) as f32 / 255.0,
        ((c >> 8) & 0xff) as f32 / 255.0,
        (c & 0xff) as f32 / 255.0,
        (c >> 24) as f32 / 255.0,
    ]
}

/// Pipelines and fixed resources of the world passes for one colour format.
pub struct WorldRenderer {
    settings: RenderSettings,
    colour_format: wgpu::TextureFormat,
    /// Samples per pixel every pipeline here (and the client's passes into the same target) is built for
    /// ([`RenderSettings::msaa_count`]); 1 = off. Fixed for the renderer's life: a new count needs a new renderer.
    msaa: u32,
    pipelines: HashMap<PassKind, wgpu::RenderPipeline>,
    /// Sky pass: the same recipes with Z test and Z write off (RENDER_2009.md §5.3).
    sky_pipelines: HashMap<PassKind, wgpu::RenderPipeline>,
    /// Translucent pass: (recipe, additive) with blending on and Z write off (RENDER_2009.md §7.1 step 7).
    blend_pipelines: HashMap<(PassKind, bool), wgpu::RenderPipeline>,
    material_layout: wgpu::BindGroupLayout,
    object_layout: wgpu::BindGroupLayout,
    frame_buffer: wgpu::Buffer,
    frame_group: wgpu::BindGroup,
    sky_frame_buffer: wgpu::Buffer,
    sky_frame_group: wgpu::BindGroup,
    wrap_sampler: wgpu::Sampler,
    clamp_sampler: wgpu::Sampler,
    /// Shared with [`crate::ModelUploader`]s (model uploads on loader threads).
    models: std::sync::Arc<ModelPipelines>,
    /// Leave out opaque world batches whose bounds lie outside the view frustum (default on; pixel-neutral).
    world_culling: bool,
    /// REN-63: lay the opaque world draws of a two-sided scene out grouped by material at upload (default on).
    world_merge: bool,
    /// CLI-1624: the x-ray pass's pipelines, built by [`WorldRenderer::prewarm`] or on first use.
    xray: std::sync::OnceLock<crate::xray::XrayPipes>,
    /// MAP-118: the world shader and pipeline layout, kept for the two-sided pipelines.
    world_module: wgpu::ShaderModule,
    world_layout: wgpu::PipelineLayout,
    /// MAP-118: the recipes again for the back faces ([`Side::Back`]) and for the front faces of filler
    /// ([`Side::Filler`]), built when the first two-sided scene is uploaded (a one-sided world never builds them).
    two_sided_pipelines: std::sync::OnceLock<TwoSidedPipelines>,
    /// The self-lit mask's pass over a world model's lit sections (CLI-1999): the unlit texture blended by its alpha.
    self_lit_overlay: wgpu::RenderPipeline,
    /// MAP-118: the opaque world draws a two-sided frame recorded, replayed for the back faces (kept between frames,
    /// so the replay allocates nothing once it has grown).
    back_runs: std::sync::Mutex<Vec<WorldRun>>,
    /// dx12-perf: the frame's batch of changed model uniforms (kept for its capacity; empty between frames).
    uploads: std::sync::Mutex<crate::model_gpu::UniformUploads>,
}

/// The pipelines of a two-sided world's opaque draws beyond the 2009 ones (MAP-118).
struct TwoSidedPipelines {
    back: HashMap<PassKind, wgpu::RenderPipeline>,
    filler: HashMap<PassKind, wgpu::RenderPipeline>,
}

/// One merged opaque world draw: (recipe, material bind group, first index, end index).
type WorldRun = (PassKind, usize, u32, u32);

/// Which faces of the world sections a pipeline draws.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Side {
    /// The faces that wind clockwise on screen; the back faces are culled. Every pipeline but the two-sided ones: the
    /// 2009 state.
    Front,
    /// Only the faces the 2009 state culls, pushed back by [`BACK_FACE_BIAS`] (the back-face pass of a two-sided
    /// world, MAP-118).
    Back,
    /// The front faces, pushed back by [`FILLER_BIAS`]: a two-sided world's filler (MAP-118).
    Filler,
}

/// Depth bias of the back-face pipelines (DC-DEFAULT: MAP-118). A back face is moved away from the eye by `constant`
/// steps of the depth format at the triangle (Depth32Float: 2^(e - 23), e the exponent of the triangle's largest
/// depth) plus `slope_scale` times the triangle's depth change per pixel. Where a front face lies at the same depth
/// (OBSERVED: about a tenth of the ROM worlds' opaque triangles have an exact opposite twin, a panel built as two
/// faces on one plane) the front face passes LESS_EQUAL and the back face fails, whichever is drawn first; the
/// lightmap draw and the multiply draw of one back face share the bias and still meet at equal depth. Our values: the
/// coplanar pairs of `tests/two_sided.rs` need a constant of at least 1 with a slope scale of at least 1 (a constant
/// alone fails at grazing angles, a slope alone where the depth is flat); 8 and 2 leave room for pairs whose corners
/// were rounded apart.
const BACK_FACE_BIAS: wgpu::DepthBiasState = wgpu::DepthBiasState {
    constant: 8,
    slope_scale: 2.0,
    clamp: 0.0,
};

/// Depth bias of a two-sided world's filler, the front faces of the vertex-lit draws painted with one flat colour, in
/// the front pass (DC-DEFAULT: MAP-118): twice [`BACK_FACE_BIAS`], so a textured back face on the same plane wins over
/// it. OBSERVED: an outer wall of a ROM world is a textured face towards the play area with a flat grey twin facing
/// out, which the composed map shows from outside as a blank panel; the textured face's back shows there instead.
const FILLER_BIAS: wgpu::DepthBiasState = wgpu::DepthBiasState {
    constant: 16,
    slope_scale: 4.0,
    clamp: 0.0,
};

/// How far (world units) a world batch's bounds must lie outside a frustum plane before it is left out: well above
/// float rounding of the plane test at world coordinates, so a batch with any pixel on screen is always drawn.
const CULL_MARGIN: f32 = 1.0;

impl fmt::Debug for WorldRenderer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WorldRenderer")
            .field("colour_format", &self.colour_format)
            .field("pipelines", &self.pipelines.len())
            .finish()
    }
}

fn blend_for(pass: PassKind, s: &RenderSettings) -> Option<wgpu::BlendState> {
    if !pass.multiplies() {
        return None;
    }
    // SPEC: RENDER_2009.md §5.2 bucket 15: SRC = DESTCOLOR, DST = SRCCOLOR if `saturate` else ZERO
    let colour = wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::Dst,
        dst_factor: if s.saturate {
            wgpu::BlendFactor::Src
        } else {
            wgpu::BlendFactor::Zero
        },
        operation: wgpu::BlendOperation::Add,
    };
    // The frame alpha is not part of the 2009 output; keep it as the lightmap pass wrote it.
    let alpha = wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::Zero,
        dst_factor: wgpu::BlendFactor::One,
        operation: wgpu::BlendOperation::Add,
    };
    Some(wgpu::BlendState {
        color: colour,
        alpha,
    })
}

/// Blend of the translucent state: SRCALPHA / INVSRCALPHA, additive SRCALPHA / ONE.
// SPEC: RENDER_2009.md §7.1 step 7 (SRC = SRCALPHA / DST = INVSRCALPHA), §5.1 step 6 and engine+0x1a9790
// (additive world models: SRC = SRCALPHA, DST = ONE)
fn translucent_blend(additive: bool) -> wgpu::BlendState {
    wgpu::BlendState {
        color: wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::SrcAlpha,
            dst_factor: if additive {
                wgpu::BlendFactor::One
            } else {
                wgpu::BlendFactor::OneMinusSrcAlpha
            },
            operation: wgpu::BlendOperation::Add,
        },
        alpha: wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::Zero,
            dst_factor: wgpu::BlendFactor::One,
            operation: wgpu::BlendOperation::Add,
        },
    }
}

fn entry_point(pass: PassKind) -> &'static str {
    match pass {
        PassKind::Flat => "fs_flat",
        PassKind::VertexLit => "fs_vertex_lit",
        PassKind::BlendVertexLit => "fs_blend_vertex_lit",
        PassKind::Lightmap => "fs_lightmap",
        PassKind::LightmappedTexture => "fs_lightmapped_texture",
        PassKind::BlendLightmapped => "fs_blend_lightmapped",
    }
}

/// Fragment entry of a recipe in the translucent pass (only the recipes a blended model can use).
fn blend_entry_point(pass: PassKind) -> Option<&'static str> {
    match pass {
        PassKind::Flat => Some("fs_flat_blend"),
        PassKind::VertexLit => Some("fs_vertex_lit_blend"),
        PassKind::BlendVertexLit => Some("fs_blend_vertex_lit_blend"),
        _ => None,
    }
}

const ALL_PASSES: [PassKind; 6] = [
    PassKind::Flat,
    PassKind::VertexLit,
    PassKind::BlendVertexLit,
    PassKind::Lightmap,
    PassKind::LightmappedTexture,
    PassKind::BlendLightmapped,
];

/// Depth state of a world pipeline: (compare, write).
struct DepthMode(wgpu::CompareFunction, bool);

#[allow(clippy::too_many_arguments)]
fn world_pipeline(
    device: &wgpu::Device,
    module: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
    label: &str,
    entry: &str,
    colour_format: wgpu::TextureFormat,
    blend: Option<wgpu::BlendState>,
    depth: DepthMode,
    msaa: u32,
    side: Side,
) -> wgpu::RenderPipeline {
    crate::determinism::render_pipeline(
        device,
        &wgpu::RenderPipelineDescriptor {
            label: Some(label),
            layout: Some(layout),
            vertex: wgpu::VertexState {
                module,
                entry_point: Some("vs_world"),
                compilation_options: Default::default(),
                buffers: &[GpuVertex::layout()],
            },
            fragment: Some(wgpu::FragmentState {
                module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: colour_format,
                    blend,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            // SPEC: RENDER_2009.md §5.1 step 4 (CULLMODE = CCW: front faces wind clockwise on screen) and
            // the DeCombat note there (FrontFace::Cw, Face::Back); DC-DEFAULT: MAP-118 the back-face pipelines cull
            // the front faces instead
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                strip_index_format: None,
                front_face: wgpu::FrontFace::Cw,
                cull_mode: Some(match side {
                    Side::Front | Side::Filler => wgpu::Face::Back,
                    Side::Back => wgpu::Face::Front,
                }),
                unclipped_depth: false,
                polygon_mode: wgpu::PolygonMode::Fill,
                conservative: false,
            },
            // SPEC: RENDER_2009.md §2.4 (ZENABLE / ZWRITEENABLE / ZFUNC = TRUE / TRUE / LESSEQUAL; the world
            // recipes keep it, §5.2); the sky and translucent variants change it (§5.3, §7.1); DC-DEFAULT: MAP-118
            // the two-sided pipelines add [`BACK_FACE_BIAS`] or [`FILLER_BIAS`]
            depth_stencil: Some(wgpu::DepthStencilState {
                format: ZBUF_FORMAT,
                depth_write_enabled: depth.1,
                depth_compare: depth.0,
                stencil: wgpu::StencilState::default(),
                bias: match side {
                    Side::Front => wgpu::DepthBiasState::default(),
                    Side::Back => BACK_FACE_BIAS,
                    Side::Filler => FILLER_BIAS,
                },
            }),
            // CLI-1593: the sample count of the frame's 3D target (1: the default state, MSAA off)
            multisample: crate::msaa::multisample_state(msaa),
            multiview: None,
            cache: None,
        },
    )
}

impl WorldRenderer {
    pub fn new(
        ctx: &GpuContext,
        colour_format: wgpu::TextureFormat,
        settings: RenderSettings,
    ) -> WorldRenderer {
        let device = &ctx.device;
        let module = crate::determinism::shader_module(
            device,
            wgpu::ShaderModuleDescriptor {
                label: Some("world.wgsl"),
                source: wgpu::ShaderSource::Wgsl(WORLD_WGSL.into()),
            },
        );
        let uniform = |binding, visibility| wgpu::BindGroupLayoutEntry {
            binding,
            visibility,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let frame_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("frame"),
            entries: &[uniform(0, wgpu::ShaderStages::VERTEX_FRAGMENT)],
        });
        let tex_entry = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let samp_entry = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        };
        let material_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("material"),
            entries: &[
                uniform(0, wgpu::ShaderStages::FRAGMENT),
                tex_entry(1),
                tex_entry(2),
                samp_entry(3),
                samp_entry(4),
            ],
        });
        let object_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("object"),
            entries: &[uniform(0, wgpu::ShaderStages::FRAGMENT)],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("world"),
            bind_group_layouts: &[&frame_layout, &material_layout],
            push_constant_ranges: &[],
        });
        let blend_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("world translucent"),
            bind_group_layouts: &[&frame_layout, &material_layout, &object_layout],
            push_constant_ranges: &[],
        });
        // CLI-1593: every pipeline that draws into the frame's 3D target carries the sample count; the client's
        // passes into the same target (debug boxes, effect quads) read it from [`WorldRenderer::msaa`]
        let msaa = settings.msaa_count();
        // CLI-1999: blended over the lit section with the Z test kept and no Z write
        let self_lit_overlay = world_pipeline(
            device,
            &module,
            &layout,
            "self-lit overlay",
            "fs_self_lit_overlay",
            colour_format,
            Some(translucent_blend(false)),
            DepthMode(wgpu::CompareFunction::LessEqual, false),
            msaa,
            Side::Front,
        );
        let mut pipelines = HashMap::new();
        let mut sky_pipelines = HashMap::new();
        let mut blend_pipelines = HashMap::new();
        for pass in ALL_PASSES {
            let entry = entry_point(pass);
            pipelines.insert(
                pass,
                world_pipeline(
                    device,
                    &module,
                    &layout,
                    entry,
                    entry,
                    colour_format,
                    blend_for(pass, &settings),
                    DepthMode(wgpu::CompareFunction::LessEqual, true),
                    msaa,
                    Side::Front,
                ),
            );
            // SPEC: RENDER_2009.md §5.3 (sky objects drawn with Z test and Z write off)
            sky_pipelines.insert(
                pass,
                world_pipeline(
                    device,
                    &module,
                    &layout,
                    "sky",
                    entry,
                    colour_format,
                    blend_for(pass, &settings),
                    DepthMode(wgpu::CompareFunction::Always, false),
                    msaa,
                    Side::Front,
                ),
            );
            if let Some(be) = blend_entry_point(pass) {
                for additive in [false, true] {
                    // SPEC: RENDER_2009.md §7.1 step 7 (ALPHABLENDENABLE on, ZWRITEENABLE off; the Z test stays)
                    blend_pipelines.insert(
                        (pass, additive),
                        world_pipeline(
                            device,
                            &module,
                            &blend_layout,
                            be,
                            be,
                            colour_format,
                            Some(translucent_blend(additive)),
                            DepthMode(wgpu::CompareFunction::LessEqual, false),
                            msaa,
                            Side::Front,
                        ),
                    );
                }
            }
        }
        let frame_buffer_of = |label| {
            crate::perf::buffer(
                device,
                &wgpu::BufferDescriptor {
                    label: Some(label),
                    size: std::mem::size_of::<FrameUniform>() as u64,
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                },
            )
        };
        let frame_buffer = frame_buffer_of("frame uniforms");
        let sky_frame_buffer = frame_buffer_of("sky frame uniforms");
        let group_of = |buf: &wgpu::Buffer| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("frame"),
                layout: &frame_layout,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: buf.as_entire_binding(),
                }],
            })
        };
        let frame_group = group_of(&frame_buffer);
        let sky_frame_group = group_of(&sky_frame_buffer);
        // SPEC: RENDER_2009.md §3.3 (per-frame filters: LINEAR with `bilinear`, mip LINEAR with `trilinear`,
        // ANISOTROPIC with `anisotropy`), §10.3 (WRAP unless the pass sets CLAMP)
        let filter = if settings.bilinear {
            wgpu::FilterMode::Linear
        } else {
            wgpu::FilterMode::Nearest
        };
        let mip = if settings.trilinear {
            wgpu::FilterMode::Linear
        } else {
            wgpu::FilterMode::Nearest
        };
        let aniso = if settings.anisotropy > 1 && settings.bilinear && settings.trilinear {
            settings.anisotropy.min(16) as u16
        } else {
            1
        };
        let wrap = || {
            crate::determinism::sampler(
                device,
                &wgpu::SamplerDescriptor {
                    label: Some("wrap"),
                    address_mode_u: wgpu::AddressMode::Repeat,
                    address_mode_v: wgpu::AddressMode::Repeat,
                    address_mode_w: wgpu::AddressMode::Repeat,
                    mag_filter: filter,
                    min_filter: filter,
                    mipmap_filter: mip,
                    anisotropy_clamp: aniso,
                    ..Default::default()
                },
            )
        };
        let wrap_sampler = wrap();
        // SPEC: RENDER_2009.md §5.2 bucket 14 (address CLAMP), §6.1 (stage 0 samples the lightmap with CLAMP)
        let clamp_sampler = crate::determinism::sampler(
            device,
            &wgpu::SamplerDescriptor {
                label: Some("clamp"),
                address_mode_u: wgpu::AddressMode::ClampToEdge,
                address_mode_v: wgpu::AddressMode::ClampToEdge,
                address_mode_w: wgpu::AddressMode::ClampToEdge,
                mag_filter: filter,
                min_filter: filter,
                mipmap_filter: wgpu::FilterMode::Nearest,
                ..Default::default()
            },
        );
        let models = ModelPipelines::new(
            ctx,
            colour_format,
            ZBUF_FORMAT,
            settings.mip_bias,
            aniso,
            msaa,
        );
        WorldRenderer {
            settings,
            colour_format,
            msaa,
            pipelines,
            sky_pipelines,
            blend_pipelines,
            material_layout,
            object_layout,
            frame_buffer,
            frame_group,
            sky_frame_buffer,
            sky_frame_group,
            wrap_sampler,
            clamp_sampler,
            models: std::sync::Arc::new(models),
            world_culling: true,
            world_merge: true,
            xray: std::sync::OnceLock::new(),
            world_module: module,
            world_layout: layout,
            two_sided_pipelines: std::sync::OnceLock::new(),
            self_lit_overlay,
            back_runs: std::sync::Mutex::new(Vec::new()),
            uploads: std::sync::Mutex::new(Default::default()),
        }
    }

    /// The pipelines of a two-sided world (MAP-118), built on the first call (the upload of a two-sided scene): every
    /// opaque world recipe with the front faces culled and [`BACK_FACE_BIAS`], and the vertex-lit recipes for filler
    /// with [`FILLER_BIAS`].
    fn two_sided_pipelines(&self, device: &wgpu::Device) -> &TwoSidedPipelines {
        self.two_sided_pipelines.get_or_init(|| {
            let make = |pass: PassKind, label: &str, side: Side| {
                let pipeline = world_pipeline(
                    device,
                    &self.world_module,
                    &self.world_layout,
                    label,
                    entry_point(pass),
                    self.colour_format,
                    blend_for(pass, &self.settings),
                    DepthMode(wgpu::CompareFunction::LessEqual, true),
                    self.msaa,
                    side,
                );
                (pass, pipeline)
            };
            TwoSidedPipelines {
                back: ALL_PASSES
                    .iter()
                    .map(|&pass| make(pass, "world back faces", Side::Back))
                    .collect(),
                filler: [PassKind::VertexLit, PassKind::BlendVertexLit]
                    .into_iter()
                    .map(|pass| make(pass, "world filler", Side::Filler))
                    .collect(),
            }
        })
    }

    pub fn colour_format(&self) -> wgpu::TextureFormat {
        self.colour_format
    }

    /// Samples per pixel of the frame's 3D target this renderer draws into (1: MSAA off). The frame loop keeps
    /// [`crate::MsaaTargets`] of this count and builds the passes it adds to the target (debug boxes, effect quads)
    /// with it. Fixed at creation: to change it, build a new renderer with the new `RenderSettings::msaa`, upload the
    /// scene again and re-upload the models (their pipelines were cloned from this renderer's).
    pub fn msaa(&self) -> u32 {
        self.msaa
    }

    /// The settings this renderer was built with.
    pub fn settings(&self) -> &RenderSettings {
        &self.settings
    }

    /// Sets the lightmap texture factor `F_lm` of the next frames (packed ARGB; 0 = white, the default): the frame
    /// uniform's factor of the lightmap passes. No pipeline depends on it.
    // SPEC: RENDER_2009.md §5.2 (`F_lm`), §13 (the engine setting)
    pub fn set_lightmap_tfactor(&mut self, v: u32) {
        self.settings.lightmap_tfactor = v;
    }

    /// Switches view-frustum culling of the opaque world batches (on by default). A batch whose bounds lie entirely
    /// outside the view volume produces no fragment, so the frame is the same either way; off records every batch
    /// (for A/B tests).
    pub fn set_world_culling(&mut self, on: bool) {
        self.world_culling = on;
    }

    pub fn world_culling(&self) -> bool {
        self.world_culling
    }

    /// REN-63: switches the material layout of the opaque world draws (on by default) for the scenes uploaded from
    /// now on. On, [`WorldRenderer::upload`] orders the opaque world batches of a two-sided scene
    /// ([`SceneMesh::two_sided`]: a map with ROM pieces; never a ROM world, whose order stays the file's) by material
    /// inside each bucket and lays their indices out in that order, so the frame records a run of visible batches of
    /// one material as one draw; off keeps the file's block order (for A/B tests). The same triangles are drawn under
    /// the same states either way; only batches of one bucket that cover the same pixels at the same depth can swap
    /// which one shows (a ROM map has such pairs: 2 pixels of one of 189 views, `tests/culling.rs`, which is why the
    /// ROM worlds keep their order).
    pub fn set_world_merge(&mut self, on: bool) {
        self.world_merge = on;
    }

    pub fn world_merge(&self) -> bool {
        self.world_merge
    }

    /// gpu-prewarm: makes, on the calling (frame) thread, every pipeline this renderer makes on demand: the model
    /// pipelines and samplers of `styles` (and of the built-in styles) and the x-ray pass. The world passes are made
    /// in [`WorldRenderer::new`]. Call it at match load and after a renderer or device rebuild, before the first frame.
    pub fn prewarm<'a>(
        &self,
        ctx: &GpuContext,
        styles: impl IntoIterator<Item = &'a crate::RenderStyle>,
    ) -> crate::PrewarmCount {
        let n = self.models.prewarm(ctx, styles);
        self.xray_pipes(ctx);
        n
    }

    fn xray_pipes(&self, ctx: &GpuContext) -> &crate::xray::XrayPipes {
        self.xray.get_or_init(|| {
            crate::xray::XrayPipes::new(ctx, &self.models, self.colour_format, self.msaa)
        })
    }

    /// The model pipelines.
    pub fn models(&self) -> &ModelPipelines {
        &self.models
    }

    /// Uploads a model with its texture list (see [`ModelPipelines::upload`]).
    pub fn upload_model(
        &self,
        ctx: &GpuContext,
        files: &ModelFiles,
        textures: &[Option<TextureImage>],
    ) -> ModelInstance {
        self.models.upload(ctx, files, textures)
    }

    /// Uploads a model with its texture list and render styles (see [`ModelPipelines::upload_look`]).
    pub fn upload_model_look(
        &self,
        ctx: &GpuContext,
        files: &ModelFiles,
        look: ModelLook<'_>,
    ) -> ModelInstance {
        self.models.upload_look(ctx, files, look)
    }

    /// Uploads a scene: buffers, every texture (through `images`, which returns `None` for names it cannot
    /// resolve; those get [`TextureImage::unbound`], the 2009 unbound stage) and every lightmap.
    pub fn upload(
        &self,
        ctx: &GpuContext,
        mesh: &SceneMesh,
        images: &mut dyn FnMut(&[u8]) -> Option<TextureImage>,
    ) -> GpuScene {
        let t0 = Instant::now();
        let device = &ctx.device;
        let mut stats = UploadStats::default();
        let mut pending = 0u64;
        let flush = |ctx: &GpuContext, bytes: u64, pending: &mut u64| {
            *pending += bytes;
            if *pending >= UPLOAD_FLUSH_BYTES {
                ctx.queue.submit(std::iter::empty());
                ctx.wait();
                *pending = 0;
            }
        };
        let white = upload_image(ctx, &TextureImage::white(), "white");
        // DISASM: engine+0x1020b0 (a texture that did not load leaves its stage unbound)
        let missing_img = TextureImage::unbound();
        let mut textures: Vec<(wgpu::Texture, MaterialInfo)> =
            Vec::with_capacity(mesh.textures.len());
        let mut decode_ms = 0f64;
        for name in &mesh.textures {
            let td = Instant::now();
            let img = images(name);
            decode_ms += td.elapsed().as_secs_f64() * 1000.0;
            let (img, found) = match img {
                Some(i) => (i, true),
                None => (missing_img.clone(), false),
            };
            if found {
                stats.textures += 1;
            } else {
                stats.missing_textures += 1;
            }
            let bytes: u64 = img.levels.iter().map(|l| l.len() as u64).sum();
            stats.texture_bytes += bytes;
            let info = MaterialInfo {
                alpha_cutoff: img.alpha_cutoff,
                bias: self.settings.mip_bias + img.mip_bias,
                // MAP-118 (the scan stops at the first texel that differs: a few reads for a real texture)
                flat: img.is_flat(),
            };
            textures.push((upload_image(ctx, &img, "world texture"), info));
            flush(ctx, bytes, &mut pending);
        }
        let n_textures = textures.len();
        let mut lightmaps = Vec::with_capacity(mesh.lightmaps.len());
        for lm in &mesh.lightmaps {
            let img = TextureImage::rgba(lm.width, lm.height, lm.rgba.clone());
            stats.lightmap_bytes += lm.rgba.len() as u64;
            lightmaps.push(upload_image(ctx, &img, "lightmap"));
            flush(ctx, lm.rgba.len() as u64, &mut pending);
        }
        let placeholder = [GpuVertex::zeroed()];
        let vertex_buffer = crate::perf::buffer_init(
            device,
            &wgpu::util::BufferInitDescriptor {
                label: Some("world vertices"),
                contents: bytemuck::cast_slice(if mesh.vertices.is_empty() {
                    &placeholder[..]
                } else {
                    &mesh.vertices
                }),
                // COPY_DST: a world model moved by its object rewrites its own vertex range (set_model_transform)
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            },
        );
        let white_view = white.create_view(&Default::default());
        let views: Vec<wgpu::TextureView> = textures
            .iter()
            .map(|(t, _)| t.create_view(&Default::default()))
            .collect();
        let lm_views: Vec<wgpu::TextureView> = lightmaps
            .iter()
            .map(|t| t.create_view(&Default::default()))
            .collect();
        let mut groups: Vec<wgpu::BindGroup> = Vec::new();
        // MAP-118: what the two-sided passes need to know of each group's first texture
        let mut group_sides: Vec<GroupSides> = Vec::new();
        let mut group_self_lit: Vec<bool> = Vec::new();
        let mut group_of: HashMap<MaterialKey, usize> = HashMap::new();
        let mut resolve = |b: &Batch| -> Option<usize> {
            if b.index_count == 0 {
                return None;
            }
            let key = if b.pass == PassKind::Lightmap {
                // undecodable lightmap: nothing to draw
                (None, None, Some(b.lightmap?), false)
            } else {
                // DC-DEFAULT: CLI-1999 (a world model's lightmapped section whose texture is a self-lit mask)
                let self_lit = b.pass == PassKind::LightmappedTexture
                    && b.tex0.is_some_and(|t| mesh.self_lit_textures.contains(&t))
                    && mesh.model_of(b.first_index).is_some();
                (b.tex0, b.tex1, None, self_lit)
            };
            if let Some(&g) = group_of.get(&key) {
                return Some(g);
            }
            let (v0, s0, info): (&wgpu::TextureView, &wgpu::Sampler, MaterialInfo) = match key {
                (_, _, Some(l), _) => (
                    &lm_views[l as usize],
                    &self.clamp_sampler,
                    MaterialInfo::default(),
                ),
                (Some(t), _, _, _) => (
                    &views[t as usize],
                    &self.wrap_sampler,
                    textures[t as usize].1,
                ),
                _ => (&white_view, &self.wrap_sampler, MaterialInfo::default()),
            };
            let (v1, bias1) = match key.1 {
                Some(t) => (&views[t as usize], textures[t as usize].1.bias),
                None => (&white_view, self.settings.mip_bias),
            };
            // SPEC: RENDER_2009.md §10.3 (ALPHAREF from the texture's command, 0 when absent; alpha test is
            // switched by the pass) — our reading: test on when the texture carries a reference
            // (open item 11: the source of the per-batch flag is UNPROVEN)
            let u = MaterialUniform {
                alpha: [
                    info.alpha_cutoff.unwrap_or(0) as f32,
                    if info.alpha_cutoff.is_some() {
                        1.0
                    } else {
                        0.0
                    },
                    info.bias,
                    bias1,
                ],
            };
            let ub = crate::perf::buffer_init(
                device,
                &wgpu::util::BufferInitDescriptor {
                    label: Some("material"),
                    contents: bytemuck::bytes_of(&u),
                    usage: wgpu::BufferUsages::UNIFORM,
                },
            );
            let g = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("material"),
                layout: &self.material_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: ub.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(v0),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::TextureView(v1),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: wgpu::BindingResource::Sampler(s0),
                    },
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: wgpu::BindingResource::Sampler(&self.wrap_sampler),
                    },
                ],
            });
            groups.push(g);
            group_self_lit.push(key.3);
            group_sides.push(GroupSides {
                flat: info.flat,
                alpha_tested: info.alpha_cutoff.is_some(),
            });
            group_of.insert(key, groups.len() - 1);
            Some(groups.len() - 1)
        };
        let mut draws = Vec::with_capacity(mesh.batches.len());
        let mut draw_model = Vec::with_capacity(mesh.batches.len());
        for b in &mesh.batches {
            if let Some(g) = resolve(b) {
                draws.push((*b, g));
                draw_model.push(mesh.model_of(b.first_index));
            }
        }
        let mut sky_draws = Vec::with_capacity(mesh.sky_batches.len());
        let mut sky_draw_model = Vec::with_capacity(mesh.sky_batches.len());
        for b in &mesh.sky_batches {
            if let Some(g) = resolve(b) {
                sky_draws.push((*b, g));
                sky_draw_model.push(mesh.sky_model_of(b.first_index));
            }
        }
        let mut blended = Vec::with_capacity(mesh.blended.len());
        for m in &mesh.blended {
            let mut d = Vec::with_capacity(m.batches.len());
            for b in &m.batches {
                if blend_entry_point(b.pass).is_none() {
                    continue;
                }
                if let Some(g) = resolve(b) {
                    d.push((*b, g));
                }
            }
            if d.is_empty() {
                continue;
            }
            let ub = crate::perf::buffer_init(
                device,
                &wgpu::util::BufferInitDescriptor {
                    label: Some("object"),
                    // y = 1: additive, its fog colour is black (RENDER_2009.md §5.1 step 6, engine+0x1a9790)
                    contents: bytemuck::cast_slice(&[
                        m.alpha,
                        if m.additive { 1.0 } else { 0.0 },
                        0.0,
                        0.0,
                    ]),
                    usage: wgpu::BufferUsages::UNIFORM,
                },
            );
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("object"),
                layout: &self.object_layout,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: ub.as_entire_binding(),
                }],
            });
            let model = m.batches.first().and_then(|b| mesh.model_of(b.first_index));
            blended.push(GpuBlended {
                draws: d,
                origin: Vec3::from(m.origin),
                base_origin: Vec3::from(m.origin),
                additive: m.additive,
                group,
                model,
            });
        }
        // REN-63: the opaque world draws of a two-sided world (a map with ROM pieces, never a ROM world) grouped by
        // material inside each bucket, their indices laid out in that order; a one-sided world keeps the file's order
        // DC-DEFAULT: REN-63
        let indices: std::borrow::Cow<'_, [u32]> = if self.world_merge && mesh.two_sided {
            std::borrow::Cow::Owned(merge_layout(
                &mesh.indices,
                &mut draws,
                &mut draw_model,
                &mut sky_draws,
                &mut blended,
            ))
        } else {
            std::borrow::Cow::Borrowed(&mesh.indices)
        };
        let index_buffer = crate::perf::buffer_init(
            device,
            &wgpu::util::BufferInitDescriptor {
                label: Some("world indices"),
                contents: bytemuck::cast_slice(if indices.is_empty() {
                    &[0u32, 0, 0][..]
                } else {
                    &indices
                }),
                usage: wgpu::BufferUsages::INDEX,
            },
        );
        // world-space bounds of every opaque draw, from the vertices its index range uses (an index outside the
        // vertex list makes the bounds infinite: never culled)
        let draw_bounds: Vec<(Vec3, Vec3)> = draws
            .iter()
            .map(|(b, _)| {
                let (mut lo, mut hi) = (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY));
                let r = b.first_index as usize..(b.first_index + b.index_count) as usize;
                for &i in indices.get(r).unwrap_or(&[]) {
                    match mesh.vertices.get(i as usize) {
                        Some(v) if Vec3::from(v.pos).is_finite() => {
                            lo = lo.min(Vec3::from(v.pos));
                            hi = hi.max(Vec3::from(v.pos));
                        }
                        _ => {
                            lo = Vec3::splat(f32::NEG_INFINITY);
                            hi = Vec3::splat(f32::INFINITY);
                            break;
                        }
                    }
                }
                (lo, hi)
            })
            .collect();
        let model_base = model_vertex_ranges(mesh);
        // MAP-118: a two-sided world's back-face pipelines are made with the scene (a load-time event), not on its
        // first frame
        if mesh.two_sided {
            self.two_sided_pipelines(device);
        }
        ctx.queue.submit(std::iter::empty());
        ctx.wait();
        stats.upload_ms = t0.elapsed().as_secs_f64() * 1000.0 - decode_ms;
        stats.decode_ms = decode_ms;
        stats.draws = draws.len() as u64;
        stats.sky_draws = sky_draws.len() as u64;
        stats.blended_objects = blended.len() as u64;
        stats.bind_groups = groups.len() as u64;
        GpuScene {
            vertex_buffer,
            index_buffer,
            draws,
            draw_model,
            draw_bounds_base: draw_bounds.clone(),
            draw_bounds,
            model_transform: vec![None; mesh.models.len()],
            model_posed: vec![Vec::new(); mesh.models.len()],
            model_base,
            model_pending: std::sync::Mutex::new(Vec::new()),
            light_layers: mesh
                .lightmaps
                .iter()
                .enumerate()
                .filter_map(|(i, l)| Some((i, l.width, l.height, (**l.layers.as_ref()?).clone())))
                .collect(),
            lightmap_first: n_textures,
            lights_off: Default::default(),
            light_pending: std::sync::Mutex::new(Vec::new()),
            sky_draws,
            blended,
            model_names: mesh.models.iter().map(|m| m.name.clone()).collect(),
            model_off: (0..mesh.models.len())
                .map(|i| mesh.start_off.contains(&i))
                .collect(),
            groups,
            _textures: textures
                .into_iter()
                .map(|t| t.0)
                .chain(lightmaps)
                .chain([white])
                .collect(),
            sky_bounds: mesh.sky_bounds,
            sky_portals: mesh.sky_portals.clone(),
            world_extents: mesh.world_extents,
            fog: mesh.fog,
            sky_fog: mesh.sky_fog,
            two_sided: mesh.two_sided,
            group_sides,
            group_self_lit,
            stats,
            sky_draw_model,
            sky_model_names: mesh.sky_models.iter().map(|m| m.name.clone()).collect(),
            sky_model_off: vec![false; mesh.sky_models.len()],
            sky_view_box: None,
        }
    }

    fn frame_uniform(&self, view_projection: Mat4, fog: Option<&Fog>) -> FrameUniform {
        let s = &self.settings;
        let (fog, fog_colour) = Fog::uniform(fog);
        FrameUniform {
            fog,
            fog_colour,
            clip_from_world: view_projection.to_cols_array_2d(),
            params: [
                if s.saturate { 2.0 } else { 1.0 },
                if s.full_bright { 2.0 } else { 1.0 },
                if s.saturate { 1.0 } else { 0.0 },
                0.0,
            ],
            lm_factor: unpack_argb(s.lightmap_factor()),
        }
    }

    /// Records the world frame into `encoder`: clear, then every batch in bucket order with the world viewport
    /// depth range [0.1, 1.0]. Opaque world only (no sky, no translucent world models, no models): the frame of
    /// the first renderer slice; [`WorldRenderer::encode_frame`] draws the rest.
    // SPEC: RENDER_2009.md §3.2 (clear colour + depth 1.0), §3.3 step 4 (main draw), §4.3 (depth split),
    // §5.1 (world pass order)
    pub fn encode(
        &self,
        ctx: &GpuContext,
        scene: &GpuScene,
        camera: &Camera,
        frame: FrameTarget<'_>,
        encoder: &mut wgpu::CommandEncoder,
    ) {
        self.encode_frame(
            ctx,
            scene,
            camera,
            frame,
            &FrameOptions::opaque_only(),
            &[],
            encoder,
        );
    }

    /// Records a full frame: the sky pass (when enabled and a sky portal is on screen), the opaque world in
    /// bucket order, the models, then the translucent and additive world models back to front.
    // SPEC: RENDER_2009.md §3.3 step 4 (main draw: world pass incl. sky, then the object queue), §5.1 steps 3-6,
    // §5.3 (sky), §7.1 (object queue order: solid world models, solid models, translucent state, sorted
    // translucent objects)
    #[allow(clippy::too_many_arguments)]
    pub fn encode_frame(
        &self,
        ctx: &GpuContext,
        scene: &GpuScene,
        camera: &Camera,
        frame: FrameTarget<'_>,
        opts: &FrameOptions,
        models: &[&ModelInstance],
        encoder: &mut wgpu::CommandEncoder,
    ) -> FrameReport {
        self.encode_frame_with_view(
            ctx,
            scene,
            camera,
            frame,
            opts,
            models,
            &[],
            &PlayerViewSettings::default(),
            encoder,
        )
    }

    /// As [`WorldRenderer::encode_frame`], then the eye-attached `view_models` (first-person weapon and hands)
    /// with the player-view camera: each instance's `position` / `rotation` is in eye space (+X right, +Y up,
    /// +Z forward), drawn with `pv`'s projection for the target's aspect, VIEW = identity and the viewport depth
    /// range [`PLAYER_VIEW_DEPTH_RANGE`], without clearing depth, after everything else of the frame. Their light
    /// sets are world lights evaluated at the instance's world place (the caller builds them at the eye). An
    /// instance must not be in both lists (one uniform buffer per instance).
    // SPEC: RENDER_2009.md §4.2 (player-view camera), §4.3 (depth split: the view models win without a depth
    // clear), §7.2 (eye-attached models switch to the player-view camera and back); DC-DEFAULT: REN-12 (proposed),
    // see DC_DEFAULTS.md (drawn last, after the translucent world objects)
    #[allow(clippy::too_many_arguments)]
    pub fn encode_frame_with_view(
        &self,
        ctx: &GpuContext,
        scene: &GpuScene,
        camera: &Camera,
        frame: FrameTarget<'_>,
        opts: &FrameOptions,
        models: &[&ModelInstance],
        view_models: &[&ModelInstance],
        pv: &PlayerViewSettings,
        encoder: &mut wgpu::CommandEncoder,
    ) -> FrameReport {
        let size = frame.size;
        // gpu-prewarm: the model pipelines a loader thread needed are made here, on the frame thread, before any model
        // is recorded (one atomic load when there are none)
        self.models.make_pending(ctx);
        // CLI-1593: the sky pass never resolves (the world pass follows it into the same target)
        let sky_target = FrameTarget {
            resolve: None,
            ..frame
        };
        scene.upload_model_poses(&ctx.queue);
        scene.upload_light_groups(&ctx.queue);
        // the G0 mutation knob (tests only; unset: no change), docs/RENDER_DETERMINISM_CONTRACT.md
        let mutate = crate::determinism::mutation();
        let mut vp = camera.view_projection();
        if mutate.arith {
            vp = Mat4::from_scale(Vec3::new(1.0 + 1.0 / 256.0, 1.0, 1.0)) * vp;
        }
        crate::perf::write_buffer(
            &ctx.queue,
            &self.frame_buffer,
            0,
            bytemuck::bytes_of(&self.frame_uniform(vp, scene.fog.as_ref())),
        );
        let mut report = FrameReport::default();
        let cc = opts.clear.unwrap_or(CLEAR_COLOUR);
        let clear = wgpu::Color {
            r: cc[0],
            g: cc[1],
            b: cc[2],
            a: cc[3],
        };
        // ---- sky (RENDER_2009.md §5.1 step 3, §5.3) ----
        // client-hudgaps: the server's sky table may replace the view box and switch sky models off
        let sky_opts = opts.sky.map(|mut s| {
            if let Some(b) = scene.sky_view_box {
                s.view_box = Some(b);
            }
            s
        });
        let any_sky = (0..scene.sky_draws.len()).any(|k| scene.sky_drawn(k));
        let sky_rect = match &sky_opts {
            Some(_) if any_sky => portal_screen_rect(vp, &scene.sky_portals, size.0, size.1),
            _ => None,
        };
        let mut colour_load = wgpu::LoadOp::Clear(clear);
        if let (Some(rect), Some(sky)) = (sky_rect, &sky_opts) {
            let view = sky_camera(camera, scene.world_extents, scene.sky_bounds, sky);
            crate::perf::write_buffer(
                &ctx.queue,
                &self.sky_frame_buffer,
                0,
                // SPEC: RENDER_2009.md §5.3 (the sky objects use the sky fog range)
                bytemuck::bytes_of(
                    &self.frame_uniform(view.view_projection, scene.sky_fog.as_ref()),
                ),
            );
            report.sky_rect = Some(rect);
            report.sky_eye = Some(view.eye.to_array());
            let stamp = crate::perf::pass_stamp("sky");
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("sky"),
                color_attachments: &[sky_target.colour_attachment(wgpu::LoadOp::Clear(clear))],
                depth_stencil_attachment: sky_target.depth_attachment(wgpu::LoadOp::Clear(1.0)),
                timestamp_writes: stamp.as_ref().map(crate::perf::PassStamp::writes),
                occlusion_query_set: None,
            });
            pass.set_viewport(0.0, 0.0, size.0 as f32, size.1 as f32, 0.0, 1.0);
            // SPEC: RENDER_2009.md §5.3 (the sky is drawn only into the screen bounds of the visible portals)
            pass.set_scissor_rect(rect[0], rect[1], rect[2] - rect[0], rect[3] - rect[1]);
            pass.set_bind_group(0, &self.sky_frame_group, &[]);
            pass.set_vertex_buffer(0, scene.vertex_buffer.slice(..));
            pass.set_index_buffer(scene.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
            report.bind_sets += 1;
            let mut current: Option<PassKind> = None;
            for (k, (b, g)) in scene.sky_draws.iter().enumerate() {
                if !scene.sky_drawn(k) {
                    continue;
                }
                if current != Some(b.pass) {
                    pass.set_pipeline(&self.sky_pipelines[&b.pass]);
                    current = Some(b.pass);
                    report.pipeline_sets += 1;
                }
                pass.set_bind_group(1, &scene.groups[*g], &[]);
                pass.draw_indexed(b.first_index..b.first_index + b.index_count, 0, 0..1);
                report.sky_draws += 1;
                report.world_tris += u64::from(b.index_count) / 3;
                report.bind_sets += 1;
                report.draw_calls += 1;
            }
            colour_load = wgpu::LoadOp::Load;
        }
        // dx12-perf: the changed model uniforms go up as one staged upload plus a copy per buffer, recorded here,
        // after the sky pass (which reads no model buffer) and before every pass that draws a model
        {
            let mut uploads = self.uploads.lock().unwrap_or_else(|e| e.into_inner());
            for m in models {
                report.uniform_bytes += m.write_fogged(&mut uploads, camera, scene.fog.as_ref());
            }
            // SPEC: RENDER_2009.md §4.2 (aspect = width / height of the camera context)
            let pv_projection = pv.projection(size.0, size.1);
            for m in view_models {
                report.uniform_bytes += m.write_view(&mut uploads, camera, pv_projection);
            }
            uploads.flush(ctx, encoder);
        }
        // ---- world, models, translucent objects ----
        // SPEC: RENDER_2009.md §5.3 (after the sky: clear depth only so the world draws over it)
        let stamp = crate::perf::pass_stamp("world");
        // CLI-1593: with `frame.resolve` set this pass is the frame's last 3D pass and resolves the samples
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("world"),
            color_attachments: &[frame.colour_attachment(colour_load)],
            depth_stencil_attachment: frame.depth_attachment(wgpu::LoadOp::Clear(1.0)),
            timestamp_writes: stamp.as_ref().map(crate::perf::PassStamp::writes),
            occlusion_query_set: None,
        });
        pass.set_viewport(
            0.0,
            0.0,
            size.0 as f32,
            size.1 as f32,
            WORLD_DEPTH_RANGE.0,
            WORLD_DEPTH_RANGE.1,
        );
        pass.set_bind_group(0, &self.frame_group, &[]);
        pass.set_vertex_buffer(0, scene.vertex_buffer.slice(..));
        pass.set_index_buffer(scene.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
        report.bind_sets += 1;
        // Bucket order, with three pixel-neutral reductions of the recorded commands (render-core):
        // - batches whose bounds lie outside the view frustum are left out: they produce no fragment;
        // - consecutive surviving batches with the same recipe and material whose index ranges touch are one draw
        //   (the same triangles in the same order under the same state);
        // - the pipeline and the material bind group are set only when they change.
        // The bucket order is untouched (RENDER_2009.md §5.1, buckets 0..22); inside a bucket the upload grouped the
        // batches by material and laid their indices out in that order (REN-63), so the run merge joins them.
        // DC-DEFAULT: REN-23 (proposed), see the staged rows (pixel-neutral: the frame is byte-identical, tests/culling.rs)
        // DC-DEFAULT: REN-63 (the material layout of a two-sided world; a ROM world keeps its order, tests/culling.rs)
        let planes = frustum_planes(vp);
        // (recipe, filler pipeline)
        let mut current: Option<(PassKind, bool)> = None;
        let mut bound: Option<usize> = None;
        let mut run: Option<WorldRun> = None;
        // MAP-118: a two-sided world draws its filler with the filler pipelines and keeps the draws it records for the
        // back-face pass (one-sided: neither is touched, the commands are the 2009 path's)
        let two_sided = scene
            .two_sided
            .then(|| self.two_sided_pipelines(&ctx.device));
        let mut back_runs = two_sided.map(|_| {
            let mut runs = self.back_runs.lock().unwrap_or_else(|p| p.into_inner());
            runs.clear();
            runs
        });
        let mut flush = |pass: &mut wgpu::RenderPass<'_>, r: WorldRun, report: &mut FrameReport| {
            let (kind, g, start, end) = r;
            let filler = two_sided.is_some() && scene.group_sides[g].filler(kind);
            if current != Some((kind, filler)) {
                match (two_sided, filler) {
                    (Some(two), true) => pass.set_pipeline(&two.filler[&kind]),
                    _ => pass.set_pipeline(&self.pipelines[&kind]),
                }
                current = Some((kind, filler));
                report.pipeline_sets += 1;
            }
            if bound != Some(g) {
                pass.set_bind_group(1, &scene.groups[g], &[]);
                bound = Some(g);
                report.bind_sets += 1;
            }
            pass.draw_indexed(start..end, 0, 0..1);
            report.draw_calls += 1;
            report.world_draws += 1;
            report.world_tris += u64::from(end - start) / 3;
            if let Some(runs) = back_runs.as_mut() {
                runs.push(r);
            }
        };
        let n_draws = scene.draws.len();
        for k in 0..n_draws {
            let i = if mutate.order { n_draws - 1 - k } else { k };
            let (b, g) = &scene.draws[i];
            // a world model switched off by its object (RENDER_2009.md §5.1 step 6)
            if scene.draw_model[i].is_some_and(|m| scene.model_off[m]) {
                continue;
            }
            if self.world_culling {
                if let Some(&(lo, hi)) = scene.draw_bounds.get(i) {
                    if box_outside(&planes, lo, hi, CULL_MARGIN) {
                        report.world_culled += 1;
                        continue;
                    }
                }
            }
            let end = b.first_index + b.index_count;
            match run.as_mut() {
                Some(r) if r.0 == b.pass && r.1 == *g && r.3 == b.first_index => r.3 = end,
                _ => {
                    if let Some(r) = run.take() {
                        flush(&mut pass, r, &mut report);
                    }
                    run = Some((b.pass, *g, b.first_index, end));
                }
            }
        }
        if let Some(r) = run.take() {
            flush(&mut pass, r, &mut report);
        }
        // A world model's self-lit mask: its lit sections' masked texels again, as the unlit texture blended by the
        // alpha over what the lightmap pair drew: lerp(lit, T0, T0.a); the unmasked texels stay lit.
        // DC-DEFAULT: CLI-1999 (the reading of the `hi` buckets 7 / 8 / 9, RENDER_2009.md §5.2, applied to the
        // lightmapped sections of world models)
        if scene.group_self_lit.iter().any(|&s| s) {
            pass.set_pipeline(&self.self_lit_overlay);
            for (i, (b, g)) in scene.draws.iter().enumerate() {
                if !scene.group_self_lit[*g]
                    || scene.draw_model[i].is_some_and(|m| scene.model_off[m])
                {
                    continue;
                }
                pass.set_bind_group(1, &scene.groups[*g], &[]);
                pass.draw_indexed(b.first_index..b.first_index + b.index_count, 0, 0..1);
                report.draw_calls += 1;
            }
        }
        // ---- back faces of a two-sided world (MAP-118) ----
        // The same draws in the same bucket order with the front faces culled and the depth biased away from the eye,
        // after every front face: a back face shows where nothing nearer was drawn, and loses to a front face on its
        // own plane (but wins over filler, which is biased further). Each back face's lightmap and multiply draws meet
        // at equal depth as the front faces' do. The vertex-lit draws painted with one flat colour (filler) or cut
        // out by an alpha test (fences, foliage, decals) keep their back faces culled. OBSERVED in the ROM worlds: what
        // the back faces add inside the original play areas is nearly all the flat grey or black filler of panels and
        // inside-out boxes a map hides behind their backs (over windows, insets, craters and facades) and cut-out
        // cards meant to be seen from one side; without those, 0.008 % of the pixels of the maps' spawn views change
        // (`tests/two_sided.rs`).
        // DC-DEFAULT: MAP-118
        if let (Some(two), Some(runs)) = (two_sided, back_runs.as_deref()) {
            let mut current: Option<PassKind> = None;
            let mut bound: Option<usize> = None;
            for &(kind, g, start, end) in runs {
                if scene.group_sides[g].one_sided(kind) {
                    continue;
                }
                if current != Some(kind) {
                    pass.set_pipeline(&two.back[&kind]);
                    current = Some(kind);
                    report.pipeline_sets += 1;
                }
                if bound != Some(g) {
                    pass.set_bind_group(1, &scene.groups[g], &[]);
                    bound = Some(g);
                    report.bind_sets += 1;
                }
                pass.draw_indexed(start..end, 0, 0..1);
                report.draw_calls += 1;
                report.world_back_draws += 1;
                report.world_tris += u64::from(end - start) / 3;
            }
        }
        drop(back_runs);
        // SPEC: RENDER_2009.md §7.1 step 6 (solid models after the solid world models), §4.3 ([0.1, 1.0])
        for k in 0..models.len() {
            let m = models[if mutate.order {
                models.len() - 1 - k
            } else {
                k
            }];
            m.record(&mut pass, camera.pos, &mut report);
            report.models += 1;
        }
        if opts.translucent && !scene.blended.is_empty() {
            // SPEC: RENDER_2009.md §7.1 step 9 (key = squared distance from the eye to the object position;
            // drawn back to front: farthest first; the comparator direction is UNPROVEN, open item 9)
            let eye = camera.pos;
            let mut order: Vec<(f32, usize)> = scene
                .blended
                .iter()
                .enumerate()
                .filter(|(_, m)| !m.model.is_some_and(|k| scene.model_off[k]))
                .map(|(i, m)| (m.origin.distance_squared(eye), i))
                .collect();
            if opts.sort_translucent {
                order.sort_by(|a, b| b.0.total_cmp(&a.0));
            }
            if mutate.order {
                order.reverse();
            }
            pass.set_bind_group(0, &self.frame_group, &[]);
            pass.set_vertex_buffer(0, scene.vertex_buffer.slice(..));
            pass.set_index_buffer(scene.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
            report.bind_sets += 1;
            for (_, i) in order {
                let m = &scene.blended[i];
                let mut current: Option<PassKind> = None;
                for (b, g) in &m.draws {
                    if current != Some(b.pass) {
                        pass.set_pipeline(&self.blend_pipelines[&(b.pass, m.additive)]);
                        current = Some(b.pass);
                        report.pipeline_sets += 1;
                    }
                    pass.set_bind_group(2, &m.group, &[]);
                    pass.set_bind_group(1, &scene.groups[*g], &[]);
                    pass.draw_indexed(b.first_index..b.first_index + b.index_count, 0, 0..1);
                    report.bind_sets += 2;
                    report.draw_calls += 1;
                    report.world_tris += u64::from(b.index_count) / 3;
                }
                report.blended_objects += 1;
            }
        }
        if !view_models.is_empty() {
            // SPEC: RENDER_2009.md §4.2 / §4.3 (same rectangle, depth range [0.0, 0.1]; restored afterwards, which a
            // pass of its own does not need)
            pass.set_viewport(
                0.0,
                0.0,
                size.0 as f32,
                size.1 as f32,
                PLAYER_VIEW_DEPTH_RANGE.0,
                PLAYER_VIEW_DEPTH_RANGE.1,
            );
            for m in view_models {
                // eye-space instances: the LOD distance is the distance from the eye, at the origin
                m.record(&mut pass, Vec3::ZERO, &mut report);
                report.view_models += 1;
            }
        }
        report
    }

    /// CLI-1624: records the x-ray pass of `draws` ([`crate::XrayModel`]: chams, skeleton, box) into `frame` after the
    /// frame's 3D pass (colour and depth loaded; every instance of `draws` must be in that frame's model list). With
    /// `frame.resolve` set this is the frame's resolving pass (the resolve alone when nothing is drawn). Returns the
    /// draw calls recorded.
    pub fn encode_xray(
        &self,
        ctx: &GpuContext,
        camera: &Camera,
        frame: FrameTarget<'_>,
        draws: &[crate::XrayModel<'_>],
        encoder: &mut wgpu::CommandEncoder,
    ) -> u64 {
        if draws.is_empty() {
            frame.encode_resolve_only(encoder);
            return 0;
        }
        let pipes = self.xray_pipes(ctx);
        pipes.encode(ctx, encoder, frame, camera, draws)
    }

    /// Renders one frame offscreen and reads it back as RGBA8 (alpha forced to 255).
    pub fn render_offscreen(
        &self,
        ctx: &GpuContext,
        scene: &GpuScene,
        camera: &Camera,
        width: u32,
        height: u32,
    ) -> Result<(FrameImage, f64), RenderError> {
        self.render_frame_offscreen(
            ctx,
            scene,
            camera,
            &FrameOptions::opaque_only(),
            &[],
            width,
            height,
        )
        .map(|(img, r)| (img, r.gpu_ms))
    }

    /// Renders a full frame (see [`WorldRenderer::encode_frame`]) offscreen and reads it back.
    #[allow(clippy::too_many_arguments)]
    pub fn render_frame_offscreen(
        &self,
        ctx: &GpuContext,
        scene: &GpuScene,
        camera: &Camera,
        opts: &FrameOptions,
        models: &[&ModelInstance],
        width: u32,
        height: u32,
    ) -> Result<(FrameImage, FrameReport), RenderError> {
        self.render_frame_offscreen_with_view(
            ctx,
            scene,
            camera,
            opts,
            models,
            &[],
            &PlayerViewSettings::default(),
            width,
            height,
        )
    }

    /// Renders a full frame with eye-attached models (see [`WorldRenderer::encode_frame_with_view`]) offscreen
    /// and reads it back.
    #[allow(clippy::too_many_arguments)]
    pub fn render_frame_offscreen_with_view(
        &self,
        ctx: &GpuContext,
        scene: &GpuScene,
        camera: &Camera,
        opts: &FrameOptions,
        models: &[&ModelInstance],
        view_models: &[&ModelInstance],
        pv: &PlayerViewSettings,
        width: u32,
        height: u32,
    ) -> Result<(FrameImage, FrameReport), RenderError> {
        self.render_frame_offscreen_xray(
            ctx,
            scene,
            camera,
            opts,
            models,
            view_models,
            pv,
            &[],
            width,
            height,
        )
    }

    /// CLI-1624: as [`WorldRenderer::render_frame_offscreen_with_view`], then the x-ray pass of `xray`
    /// ([`WorldRenderer::encode_xray`]; empty: no pass) before the read-back. The shop preview and the tests draw a
    /// style on a model with it.
    #[allow(clippy::too_many_arguments)]
    pub fn render_frame_offscreen_xray(
        &self,
        ctx: &GpuContext,
        scene: &GpuScene,
        camera: &Camera,
        opts: &FrameOptions,
        models: &[&ModelInstance],
        view_models: &[&ModelInstance],
        pv: &PlayerViewSettings,
        xray: &[crate::XrayModel<'_>],
        width: u32,
        height: u32,
    ) -> Result<(FrameImage, FrameReport), RenderError> {
        let device = &ctx.device;
        let extent = wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        };
        let target = crate::perf::texture(
            device,
            &wgpu::TextureDescriptor {
                label: Some("offscreen colour"),
                size: extent,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: self.colour_format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            },
        );
        let depth = crate::perf::texture(
            device,
            &wgpu::TextureDescriptor {
                label: Some("offscreen depth"),
                size: extent,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: ZBUF_FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            },
        );
        let tv = target.create_view(&Default::default());
        let dv = depth.create_view(&Default::default());
        // CLI-1593: with MSAA the passes draw into multisampled textures and the world pass (the last 3D pass of
        // this frame) resolves into the read-back target
        let ms = crate::msaa::MsaaTargets::new(ctx, self.colour_format, (width, height), self.msaa);
        let t = Instant::now();
        let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("frame"),
        });
        let pass_target = |resolves: bool| match &ms {
            Some(ms) => ms.target(resolves.then_some(&tv)),
            None => FrameTarget {
                colour: &tv,
                depth: &dv,
                size: (width, height),
                resolve: None,
            },
        };
        let mut report = self.encode_frame_with_view(
            ctx,
            scene,
            camera,
            pass_target(xray.is_empty()),
            opts,
            models,
            view_models,
            pv,
            &mut enc,
        );
        if !xray.is_empty() {
            report.draw_calls += self.encode_xray(ctx, camera, pass_target(true), xray, &mut enc);
        }
        ctx.queue.submit([enc.finish()]);
        ctx.wait();
        report.gpu_ms = t.elapsed().as_secs_f64() * 1000.0;
        let img = read_back_texture(ctx, &target, width, height, self.colour_format)?;
        Ok((img, report))
    }

    /// The editor viewport's entry (docs/MAPKIT_PLAN.md D7, MAP-27): records the same frame as
    /// [`WorldRenderer::render_frame_offscreen_xray`] (sky, world, models, translucent objects, eye-attached models,
    /// then the x-ray pass when `xray` is not empty) into `target`, a colour + depth pair the caller keeps across
    /// frames ([`OffscreenTarget`]), and submits it. The colour stays on the GPU: the caller samples
    /// [`OffscreenTarget::view`] from its own pass (an `egui::PaintCallback`, a blit) and the queue's submission
    /// order guarantees the frame is complete by then; nothing blocks here, so [`FrameReport::gpu_ms`] stays 0.
    /// [`OffscreenTarget::read_back`] fetches the pixels when a caller wants them (a viewport screenshot).
    ///
    /// `target` must have been made for this renderer's colour format and sample count
    /// ([`OffscreenTarget::for_renderer`]); with MSAA on the frame's last 3D pass resolves into the single-sample
    /// colour texture, exactly as the read-back path does.
    #[allow(clippy::too_many_arguments)]
    pub fn render_frame_to_target(
        &self,
        ctx: &GpuContext,
        scene: &GpuScene,
        camera: &Camera,
        opts: &FrameOptions,
        models: &[&ModelInstance],
        view_models: &[&ModelInstance],
        pv: &PlayerViewSettings,
        xray: &[crate::XrayModel<'_>],
        target: &OffscreenTarget,
    ) -> FrameReport {
        let mut enc = ctx
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("viewport frame"),
            });
        let mut report = self.encode_frame_with_view(
            ctx,
            scene,
            camera,
            target.frame_target(xray.is_empty()),
            opts,
            models,
            view_models,
            pv,
            &mut enc,
        );
        if !xray.is_empty() {
            report.draw_calls +=
                self.encode_xray(ctx, camera, target.frame_target(true), xray, &mut enc);
        }
        ctx.queue.submit([enc.finish()]);
        report
    }
}

/// Copies `texture` (a `width` x `height` single-sample colour texture of `format` with `COPY_SRC`) into a
/// mapped buffer and unpacks it as RGBA8 with alpha 255: the one read-back of every offscreen path (the frame
/// read-backs above and [`OffscreenTarget::read_back`]). Blocks until the GPU has finished every earlier
/// submission.
pub(crate) fn read_back_texture(
    ctx: &GpuContext,
    texture: &wgpu::Texture,
    width: u32,
    height: u32,
    format: wgpu::TextureFormat,
) -> Result<FrameImage, RenderError> {
    let device = &ctx.device;
    let extent = wgpu::Extent3d {
        width,
        height,
        depth_or_array_layers: 1,
    };
    let row = 4 * width;
    let padded =
        row.div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let buffer = crate::perf::buffer(
        device,
        &wgpu::BufferDescriptor {
            label: Some("read-back"),
            size: padded as u64 * height as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        },
    );
    let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("copy"),
    });
    enc.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded),
                rows_per_image: Some(height),
            },
        },
        extent,
    );
    ctx.queue.submit([enc.finish()]);
    let slice = buffer.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |r| {
        let _ = tx.send(r);
    });
    ctx.wait();
    rx.recv()
        .map_err(|e| RenderError::Readback(e.to_string()))?
        .map_err(|e| RenderError::Readback(e.to_string()))?;
    let data = slice.get_mapped_range();
    let bgra = matches!(
        format,
        wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Bgra8UnormSrgb
    );
    let rgba = unpack_rows(&data, width, height, padded, bgra);
    drop(data);
    buffer.unmap();
    Ok(FrameImage {
        width,
        height,
        rgba,
    })
}

/// A colour + depth target a caller keeps between frames and draws [`WorldRenderer::render_frame_to_target`]
/// into: the editor viewport of dc-mapkit (docs/MAPKIT_PLAN.md D7) samples its colour texture from an
/// `egui::PaintCallback` instead of reading the pixels back.
///
/// The colour texture is single-sample, of the renderer's colour format ([`OffscreenTarget::format`];
/// [`OFFSCREEN_FORMAT`] = `Rgba8Unorm` for a headless renderer), made with `RENDER_ATTACHMENT | TEXTURE_BINDING |
/// COPY_SRC`, so it can be sampled by any pass on the same device and still read back
/// ([`OffscreenTarget::read_back`], the same unpacking as the frame read-backs). With the renderer's MSAA count
/// above 1 the target also holds the multisampled colour and depth ([`MsaaTargets`](crate::MsaaTargets)) the 3D
/// passes draw into, and the frame's last 3D pass resolves into the colour texture (CLI-1593). Sizes are clamped
/// to at least 1 x 1; [`OffscreenTarget::resize`] makes the textures again only when the size changed (the
/// previous textures are dropped: a caller that registered the old view with its UI toolkit re-registers the new
/// one, [`OffscreenTarget::generation`] tells it when).
// DC-DEFAULT: MAP-27 (the viewport target: format, usage, MSAA resolve, resize, read-back)
pub struct OffscreenTarget {
    colour: wgpu::Texture,
    colour_view: wgpu::TextureView,
    _depth: wgpu::Texture,
    depth_view: wgpu::TextureView,
    msaa: Option<crate::msaa::MsaaTargets>,
    size: (u32, u32),
    format: wgpu::TextureFormat,
    samples: u32,
    generation: u64,
}

impl fmt::Debug for OffscreenTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OffscreenTarget")
            .field("size", &self.size)
            .field("format", &self.format)
            .field("samples", &self.samples)
            .field("generation", &self.generation)
            .finish()
    }
}

impl OffscreenTarget {
    /// A target of `size` for frames in `format` with `samples` per pixel (1 = MSAA off).
    pub fn new(
        ctx: &GpuContext,
        format: wgpu::TextureFormat,
        samples: u32,
        size: (u32, u32),
    ) -> OffscreenTarget {
        let size = (size.0.max(1), size.1.max(1));
        let extent = wgpu::Extent3d {
            width: size.0,
            height: size.1,
            depth_or_array_layers: 1,
        };
        let colour = crate::perf::texture(
            &ctx.device,
            &wgpu::TextureDescriptor {
                label: Some("viewport colour"),
                size: extent,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            },
        );
        let depth = crate::perf::texture(
            &ctx.device,
            &wgpu::TextureDescriptor {
                label: Some("viewport depth"),
                size: extent,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: ZBUF_FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            },
        );
        OffscreenTarget {
            colour_view: colour.create_view(&Default::default()),
            colour,
            depth_view: depth.create_view(&Default::default()),
            _depth: depth,
            msaa: crate::msaa::MsaaTargets::new(ctx, format, size, samples),
            size,
            format,
            samples: samples.max(1),
            generation: 0,
        }
    }

    /// A target for `renderer`'s colour format and sample count.
    pub fn for_renderer(
        ctx: &GpuContext,
        renderer: &WorldRenderer,
        size: (u32, u32),
    ) -> OffscreenTarget {
        OffscreenTarget::new(ctx, renderer.colour_format(), renderer.msaa(), size)
    }

    /// Makes the textures again at `size` when it differs from the current one (clamped to 1 x 1); returns
    /// whether they were remade (then [`OffscreenTarget::view`] is a new view).
    pub fn resize(&mut self, ctx: &GpuContext, size: (u32, u32)) -> bool {
        let size = (size.0.max(1), size.1.max(1));
        if size == self.size {
            return false;
        }
        let generation = self.generation + 1;
        *self = OffscreenTarget::new(ctx, self.format, self.samples, size);
        self.generation = generation;
        true
    }

    /// Counts the times the textures were remade ([`OffscreenTarget::resize`]); a caller that keeps a handle to
    /// the view compares it with the one it registered.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    /// The colour texture's format (what a sampler or UI toolkit registers the view with).
    pub fn format(&self) -> wgpu::TextureFormat {
        self.format
    }

    /// Samples per pixel the 3D passes draw with (1 = MSAA off).
    pub fn samples(&self) -> u32 {
        self.samples
    }

    /// The single-sample colour texture (the frame once drawn, resolved with MSAA on).
    pub fn texture(&self) -> &wgpu::Texture {
        &self.colour
    }

    /// The view of [`OffscreenTarget::texture`] a caller samples from.
    pub fn view(&self) -> &wgpu::TextureView {
        &self.colour_view
    }

    /// The frame target of one 3D pass into this target: with MSAA on the multisampled attachments, resolving
    /// into the colour texture when `resolves` (the frame's last 3D pass); with MSAA off the colour and depth
    /// views themselves (`resolves` is then irrelevant). What [`WorldRenderer::render_frame_to_target`] hands
    /// each pass; a caller that records its own passes into the same encoder (debug boxes, effect quads) uses it
    /// the same way.
    pub fn frame_target(&self, resolves: bool) -> FrameTarget<'_> {
        match &self.msaa {
            Some(ms) => ms.target(resolves.then_some(&self.colour_view)),
            None => FrameTarget::new(&self.colour_view, &self.depth_view, self.size),
        }
    }

    /// The colour texture's pixels as RGBA8 (alpha 255; the same unpacking as the frame read-backs). Blocks until
    /// every earlier submission is done.
    pub fn read_back(&self, ctx: &GpuContext) -> Result<FrameImage, RenderError> {
        read_back_texture(ctx, &self.colour, self.size.0, self.size.1, self.format)
    }
}

/// Rows of a mapped read-back buffer (`padded` bytes apart, 4 bytes per pixel) as tight RGBA8 with alpha 255;
/// `bgra` swaps the first and third channel. Used by every offscreen read-back.
pub fn unpack_rows(data: &[u8], width: u32, height: u32, padded: u32, bgra: bool) -> Vec<u8> {
    let row = 4 * width as usize;
    let mut rgba = vec![0u8; row * height as usize];
    for (dst, src) in rgba.chunks_exact_mut(row).zip(data.chunks(padded as usize)) {
        dst.copy_from_slice(&src[..row]);
        for p in dst.as_chunks_mut::<4>().0 {
            if bgra {
                p.swap(0, 2);
            }
            p[3] = 255;
        }
    }
    rgba
}

/// What a full frame draws besides the opaque world.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FrameOptions {
    /// Sky pass with these settings; `None` leaves the clear colour behind the sky portals.
    pub sky: Option<SkySettings>,
    /// Translucent and additive world models.
    pub translucent: bool,
    /// Sort the translucent objects back to front (`sort_translucent`, default 1); off draws in scene order.
    // SPEC: RENDER_2009.md §13 (sort_translucent default 1), §7.1 step 9
    pub sort_translucent: bool,
    /// The colour the frame is cleared to (`None`: [`CLEAR_COLOUR`]). The menu's character view clears to a
    /// transparent colour and keys it out (engineering only, no 2009 rule).
    pub clear: Option<[f64; 4]>,
}

impl Default for FrameOptions {
    fn default() -> Self {
        FrameOptions {
            sky: Some(SkySettings::default()),
            translucent: true,
            sort_translucent: true,
            clear: None,
        }
    }
}

impl FrameOptions {
    /// The first slice's frame: opaque world only.
    pub fn opaque_only() -> FrameOptions {
        FrameOptions {
            sky: None,
            translucent: false,
            sort_translucent: true,
            clear: None,
        }
    }
}

/// What a recorded frame drew.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct FrameReport {
    /// Scissor of the sky pass `[x0, y0, x1, y1]` in pixels, when the sky was drawn.
    pub sky_rect: Option<[u32; 4]>,
    pub sky_eye: Option<[f32; 3]>,
    pub sky_draws: u64,
    pub models: u64,
    pub blended_objects: u64,
    /// Eye-attached models drawn with the player-view camera.
    pub view_models: u64,
    /// Submit-to-completion time of the frame, ms (offscreen renders only).
    pub gpu_ms: f64,
    /// Commands the frame recorded: draw calls, bind-group sets and pipeline sets over every pass of
    /// [`WorldRenderer::encode_frame_with_view`] (sky, world, models, translucent objects, view models).
    pub draw_calls: u64,
    pub bind_sets: u64,
    pub pipeline_sets: u64,
    /// Opaque world draw calls recorded, and world batches left out because their bounds lie outside the view
    /// frustum.
    pub world_draws: u64,
    pub world_culled: u64,
    /// Bytes of model uniforms (instance block + bone palette) written to the queue for this frame.
    pub uniform_bytes: u64,
    /// World triangles drawn (opaque world, sky and translucent world models; perf-g1's visibility measure). The
    /// back-face pass of a two-sided world submits its triangles again and counts them again.
    pub world_tris: u64,
    /// Back-face draw calls of a two-sided world (MAP-118): the opaque world draws replayed with the back-face
    /// pipelines (0 for a one-sided world). Also counted in `draw_calls`, not in `world_draws`.
    pub world_back_draws: u64,
}

/// One translucent or additive world model on the GPU.
struct GpuBlended {
    draws: Vec<(Batch, usize)>,
    origin: Vec3,
    /// `origin` at the file position (before any model transform).
    base_origin: Vec3,
    additive: bool,
    group: wgpu::BindGroup,
    /// Its scene model (index into [`GpuScene::model_names`]).
    model: Option<usize>,
}

/// Bind-group key: (first texture, second texture, lightmap).
/// (first texture, second texture, lightmap, a world model's self-lit mask).
type MaterialKey = (Option<u32>, Option<u32>, Option<u32>, bool);

/// Where a frame goes: colour and depth views of one size.
///
/// With MSAA on (`RenderSettings::msaa` > 1) `colour` and `depth` are the multisampled textures of
/// [`crate::MsaaTargets`] (same sample count as the pipelines), and `resolve` names the single-sample view the frame's
/// LAST 3D pass resolves the samples into (the gamma stage's target or the screen); every earlier pass into the same
/// target is recorded with `resolve: None`. Exactly one pass per frame resolves. With MSAA off `resolve` is `None`
/// and the attachments are what they always were.
#[derive(Debug, Clone, Copy)]
pub struct FrameTarget<'a> {
    pub colour: &'a wgpu::TextureView,
    pub depth: &'a wgpu::TextureView,
    pub size: (u32, u32),
    /// CLI-1593: the single-sample view this pass resolves `colour` into, for the frame's last 3D pass with MSAA on.
    /// `None`: no resolve in this pass (MSAA off, or a later pass of the frame resolves).
    pub resolve: Option<&'a wgpu::TextureView>,
}

impl<'a> FrameTarget<'a> {
    /// A single-sample target (no resolve): the frame as drawn with MSAA off, or a pass before the resolving one.
    pub fn new(
        colour: &'a wgpu::TextureView,
        depth: &'a wgpu::TextureView,
        size: (u32, u32),
    ) -> Self {
        FrameTarget {
            colour,
            depth,
            size,
            resolve: None,
        }
    }

    /// The colour attachment of a pass into this target: `load`, then stored; with `resolve` set the samples are
    /// resolved into it and the multisampled colour is discarded (nothing reads it after the resolve).
    pub fn colour_attachment(
        &self,
        load: wgpu::LoadOp<wgpu::Color>,
    ) -> Option<wgpu::RenderPassColorAttachment<'a>> {
        Some(wgpu::RenderPassColorAttachment {
            view: self.colour,
            resolve_target: self.resolve,
            ops: wgpu::Operations {
                load,
                store: if self.resolve.is_some() {
                    wgpu::StoreOp::Discard
                } else {
                    wgpu::StoreOp::Store
                },
            },
        })
    }

    /// The depth attachment of a pass into this target: `load`, then stored, except in the resolving pass (the
    /// frame's last 3D pass), which discards the multisampled depth.
    pub fn depth_attachment(
        &self,
        load: wgpu::LoadOp<f32>,
    ) -> Option<wgpu::RenderPassDepthStencilAttachment<'a>> {
        Some(wgpu::RenderPassDepthStencilAttachment {
            view: self.depth,
            depth_ops: Some(wgpu::Operations {
                load,
                store: if self.resolve.is_some() {
                    wgpu::StoreOp::Discard
                } else {
                    wgpu::StoreOp::Store
                },
            }),
            stencil_ops: None,
        })
    }

    /// Records a pass that draws nothing and only resolves the samples into `resolve` (the fallback of a pass that
    /// was named the frame's resolving pass but had nothing to draw, so the frame still resolves exactly once).
    /// Nothing is recorded without `resolve`.
    pub fn encode_resolve_only(&self, encoder: &mut wgpu::CommandEncoder) {
        if self.resolve.is_none() {
            return;
        }
        let _pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("msaa resolve"),
            color_attachments: &[self.colour_attachment(wgpu::LoadOp::Load)],
            depth_stencil_attachment: self.depth_attachment(wgpu::LoadOp::Load),
            timestamp_writes: None,
            occlusion_query_set: None,
        });
    }
}

/// A material group's first texture as the two-sided passes see it (MAP-118).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct GroupSides {
    /// One flat colour ([`TextureImage::is_flat`]).
    flat: bool,
    /// The texture carries an alpha-test reference (cut-out cards: fences, foliage, decals).
    alpha_tested: bool,
}

impl GroupSides {
    /// A vertex-lit draw over this group keeps its back faces culled in a two-sided world.
    fn one_sided(self, kind: PassKind) -> bool {
        vertex_lit(kind) && (self.flat || self.alpha_tested)
    }

    /// A vertex-lit draw over this group is filler: its front faces lose to a back face on their plane.
    fn filler(self, kind: PassKind) -> bool {
        vertex_lit(kind) && self.flat && !self.alpha_tested
    }
}

/// The recipes that sample their texture in the same draw as the vertex colour (no lightmap pair).
fn vertex_lit(kind: PassKind) -> bool {
    matches!(kind, PassKind::VertexLit | PassKind::BlendVertexLit)
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
struct MaterialInfo {
    alpha_cutoff: Option<u8>,
    bias: f32,
    /// The texture is one flat colour ([`TextureImage::is_flat`]; MAP-118).
    flat: bool,
}

pub(crate) fn upload_image(ctx: &GpuContext, img: &TextureImage, label: &str) -> wgpu::Texture {
    let tex = crate::perf::texture(
        &ctx.device,
        &wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width: img.width.max(1),
                height: img.height.max(1),
                depth_or_array_layers: 1,
            },
            mip_level_count: img.levels.len().max(1) as u32,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        },
    );
    for (i, level) in img.levels.iter().enumerate() {
        let w = (img.width >> i).max(1);
        let h = (img.height >> i).max(1);
        if level.len() < (w * h * 4) as usize {
            continue;
        }
        crate::perf::write_texture(
            &ctx.queue,
            wgpu::TexelCopyTextureInfo {
                texture: &tex,
                mip_level: i as u32,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &level[..(w * h * 4) as usize],
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4 * w),
                rows_per_image: Some(h),
            },
            wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
    }
    tex
}

/// Upload counters and times.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct UploadStats {
    pub textures: u64,
    pub missing_textures: u64,
    pub texture_bytes: u64,
    pub lightmap_bytes: u64,
    pub draws: u64,
    /// Sky-pass draws and translucent objects uploaded.
    pub sky_draws: u64,
    pub blended_objects: u64,
    pub bind_groups: u64,
    /// Time spent in the caller's image callback (ROM read + DTX decode).
    pub decode_ms: f64,
    /// Time spent creating and filling GPU resources.
    pub upload_ms: f64,
}

/// A scene resident on the GPU.
pub struct GpuScene {
    vertex_buffer: wgpu::Buffer,
    index_buffer: wgpu::Buffer,
    draws: Vec<(Batch, usize)>,
    /// The scene model of each draw (`None`: the level geometry).
    draw_model: Vec<Option<usize>>,
    /// World-space bounds (min, max) of each entry of `draws`, and the same at the file position.
    draw_bounds: Vec<(Vec3, Vec3)>,
    draw_bounds_base: Vec<(Vec3, Vec3)>,
    /// Per world model ([`GpuScene::model_names`] order): its vertex range at the file position (first vertex, the
    /// vertices), its current transform (`None`: the file position), its transformed vertices (a reused buffer)
    /// and the models whose vertex range still has to be written to the GPU.
    model_base: Vec<(u32, Vec<GpuVertex>)>,
    model_transform: Vec<Option<Affine3A>>,
    model_posed: Vec<Vec<GpuVertex>>,
    model_pending: std::sync::Mutex<Vec<usize>>,
    /// DSV-742: the lightmaps that carry light groups (lightmap index, size, layers), the index of the first lightmap
    /// in `_textures`, the groups switched off (lower case) and the lightmaps still to be written to the GPU.
    light_layers: Vec<(usize, u32, u32, crate::LightLayers)>,
    lightmap_first: usize,
    lights_off: std::collections::BTreeSet<Vec<u8>>,
    light_pending: std::sync::Mutex<Vec<usize>>,
    sky_draws: Vec<(Batch, usize)>,
    blended: Vec<GpuBlended>,
    /// Names of the world models of the scene ([`SceneMesh::models`] order) and which of them are switched off.
    model_names: Vec<Vec<u8>>,
    model_off: Vec<bool>,
    groups: Vec<wgpu::BindGroup>,
    _textures: Vec<wgpu::Texture>,
    /// Bounds of the sky geometry (the default sky view box is its centre).
    pub sky_bounds: Option<([f32; 3], [f32; 3])>,
    pub sky_portals: Vec<Vec<[f32; 3]>>,
    /// The world's extents (the sky eye is placed by the eye's position inside them).
    pub world_extents: Option<([f32; 3], [f32; 3])>,
    pub stats: UploadStats,
    /// Linear fog of the world pass (world sections and models) and of the sky pass; `None` = no fog. Taken from
    /// the scene mesh (the world settings); a caller may replace it (for example with a server's values).
    pub fog: Option<Fog>,
    pub sky_fog: Option<Fog>,
    /// Draw the back faces of the opaque world draws too ([`SceneMesh::two_sided`], the world's `two_sided` setting;
    /// false for every ROM world). The frame then replays its opaque world draws with the back-face pipelines after
    /// the front faces ([`FrameReport::world_back_draws`]), but for the vertex-lit draws painted with one flat colour
    /// (filler, whose front faces lose to a back face on their plane) or cut out by an alpha test; the sky, the models
    /// and the translucent world models stay one-sided. A caller may switch it (the A/B tests).
    // DC-DEFAULT: MAP-118
    pub two_sided: bool,
    /// Per material bind group: what the two-sided passes need to know of its first texture (MAP-118).
    group_sides: Vec<GroupSides>,
    /// Per material bind group: a world model's self-lit mask (CLI-1999).
    group_self_lit: Vec<bool>,
    /// The sky model of each entry of `sky_draws`, the sky models' names and which are switched off.
    sky_draw_model: Vec<Option<usize>>,
    sky_model_names: Vec<Vec<u8>>,
    sky_model_off: Vec<bool>,
    /// The sky view box of the server's sky table; when set it replaces the frame options' view box (`None`: the
    /// frame options decide, the viewer's default).
    // EVIDENCE: engine+0xa44f0 (DISASM: the table's 48-byte block is kept in the client state), engine+0xfb8c0 (the
    // sky eye is placed in floats 6..11 of that block)
    pub sky_view_box: Option<([f32; 3], [f32; 3])>,
}

impl GpuScene {
    /// Names of the sky world models of the scene ([`SceneMesh::sky_models`] order).
    pub fn sky_model_names(&self) -> &[Vec<u8>] {
        &self.sky_model_names
    }

    /// Switches the sky model `i` of [`GpuScene::sky_model_names`] on or off for the sky pass (all are on after the
    /// upload; the 2009 client draws only the sky objects its server's sky table names).
    // EVIDENCE: engine+0x188c0 (only the table's objects become sky objects), engine+0x193ea0 (no sky pass without
    // sky objects)
    pub fn set_sky_model_shown(&mut self, i: usize, on: bool) {
        if let Some(o) = self.sky_model_off.get_mut(i) {
            *o = !on;
        }
    }

    /// Whether any sky draw is left after the sky model switches.
    fn sky_drawn(&self, k: usize) -> bool {
        !self
            .sky_draw_model
            .get(k)
            .copied()
            .flatten()
            .is_some_and(|m| self.sky_model_off.get(m).copied().unwrap_or(false))
    }
}

impl GpuScene {
    /// Names of the world models of the scene (nested render worlds built into the main view or the translucent pass).
    pub fn model_names(&self) -> &[Vec<u8>] {
        &self.model_names
    }

    /// Switches the world model `i` of [`GpuScene::model_names`] on or off (its draws are skipped while off).
    // SPEC: RENDER_2009.md §5.1 step 6 (the object queue draws a world model only with the visible bit of its object)
    pub fn set_model_shown(&mut self, i: usize, on: bool) {
        if let Some(o) = self.model_off.get_mut(i) {
            *o = !on;
        }
    }

    /// Whether the world model `i` is drawn.
    pub fn model_shown(&self, i: usize) -> bool {
        self.model_off.get(i).is_some_and(|o| !o)
    }

    /// Places the world model `i` of [`GpuScene::model_names`]: every vertex `p` of it is drawn at `t * p` (`None`:
    /// at its file position). The model's vertex range is rewritten on the GPU at the next frame; its culling bounds
    /// and (for a translucent model) its sort position follow. Nothing is done when `t` equals the current
    /// transform, and nothing is allocated after the model's first move.
    // SPEC: RENDER_2009.md §5.1 step 6 (world models are drawn by the object queue, placed by their object)
    // DC-DEFAULT: REN-62 (proposed, w1-doors) the moved model's vertices are rewritten in place
    pub fn set_model_transform(&mut self, i: usize, t: Option<Affine3A>) {
        let Some(cur) = self.model_transform.get_mut(i) else {
            return;
        };
        if *cur == t {
            return;
        }
        *cur = t;
        let (_, base) = &self.model_base[i];
        let posed = &mut self.model_posed[i];
        posed.clear();
        if let Some(a) = t {
            posed.extend(base.iter().map(|v| GpuVertex {
                pos: a.transform_point3(Vec3::from(v.pos)).to_array(),
                ..*v
            }));
        }
        for (d, m) in self.draw_model.iter().enumerate() {
            if *m == Some(i) {
                let b = self.draw_bounds_base[d];
                self.draw_bounds[d] = match t {
                    Some(a) => transformed_bounds(a, b),
                    None => b,
                };
            }
        }
        for b in &mut self.blended {
            if b.model == Some(i) {
                b.origin = t.map_or(b.base_origin, |a| a.transform_point3(b.base_origin));
            }
        }
        let mut p = self.model_pending.lock().unwrap_or_else(|e| e.into_inner());
        if !p.contains(&i) {
            p.push(i);
        }
    }

    /// Switches the world's light group `name` (compared without case) on or off: the lightmaps that carry it are
    /// composed again (their base plus the groups on) and written to the GPU at the next frame. Every group starts
    /// on (REN-9). Returns whether any lightmap carries the group.
    // DC-DEFAULT: DSV-742 (proposed) the server's light group states switch the lightmap layers
    pub fn set_light_group(&mut self, name: &[u8], on: bool) -> bool {
        let key = name.to_ascii_lowercase();
        let changed = if on {
            self.lights_off.remove(&key)
        } else {
            self.lights_off.insert(key.clone())
        };
        let mut hit = false;
        let mut p = self.light_pending.lock().unwrap_or_else(|e| e.into_inner());
        for (k, (_, _, _, l)) in self.light_layers.iter().enumerate() {
            if l.groups.iter().any(|(n, _)| *n == key) {
                hit = true;
                if changed && !p.contains(&k) {
                    p.push(k);
                }
            }
        }
        hit
    }

    /// Whether the light group `name` is drawn (every group starts on).
    pub fn light_group_on(&self, name: &[u8]) -> bool {
        !self.lights_off.contains(&name.to_ascii_lowercase())
    }

    /// Writes the lightmaps whose light groups changed since the last frame.
    fn upload_light_groups(&self, queue: &wgpu::Queue) {
        let mut p = self.light_pending.lock().unwrap_or_else(|e| e.into_inner());
        for &k in p.iter() {
            let (i, w, h, l) = &self.light_layers[k];
            let Some(tex) = self._textures.get(self.lightmap_first + i) else {
                continue;
            };
            let rgba = l.compose(|n| !self.lights_off.contains(n));
            crate::perf::write_texture(
                queue,
                wgpu::TexelCopyTextureInfo {
                    texture: tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                &rgba,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(4 * w.max(&1)),
                    rows_per_image: Some(*h.max(&1)),
                },
                wgpu::Extent3d {
                    width: *w.max(&1),
                    height: *h.max(&1),
                    depth_or_array_layers: 1,
                },
            );
        }
        p.clear();
    }

    /// The current transform of world model `i` (`None`: the file position).
    pub fn model_transform(&self, i: usize) -> Option<Affine3A> {
        self.model_transform.get(i).copied().flatten()
    }

    /// Writes the vertex ranges of the models placed since the last frame.
    fn upload_model_poses(&self, queue: &wgpu::Queue) {
        let mut p = self.model_pending.lock().unwrap_or_else(|e| e.into_inner());
        for &i in p.iter() {
            let (first, base) = &self.model_base[i];
            let data = if self.model_transform[i].is_some() {
                &self.model_posed[i]
            } else {
                base
            };
            if !data.is_empty() {
                let at = *first as u64 * std::mem::size_of::<GpuVertex>() as u64;
                queue.write_buffer(&self.vertex_buffer, at, bytemuck::cast_slice(data));
            }
        }
        p.clear();
    }
}

/// The vertex range of each world model of `mesh` (from the lowest to the highest vertex its indices use: the scene
/// builder appends a model's vertices together with its indices) and a copy of those vertices.
/// REN-63: orders the opaque world draws by (bucket, material bind group), keeping their order inside each pair, and
/// returns an index list in which every draw's triangles follow those of the draw before it (the opaque draws first,
/// then the sky draws and the translucent models' draws in their own order); every `first_index` is moved to its new
/// place. Consecutive drawn batches of one material then have touching index ranges, so the frame records them as
/// one draw: a whole material of a bucket when nothing of it is culled. A range outside `indices` is kept empty.
fn merge_layout(
    indices: &[u32],
    draws: &mut Vec<(Batch, usize)>,
    draw_model: &mut Vec<Option<usize>>,
    sky_draws: &mut [(Batch, usize)],
    blended: &mut [GpuBlended],
) -> Vec<u32> {
    let mut order: Vec<usize> = (0..draws.len()).collect();
    // stable: the bucket order of RENDER_2009.md §5.1 step 5 stays, and inside a material the block order
    order.sort_by_key(|&i| (draws[i].0.bucket, draws[i].1));
    let (old_draws, old_model) = (std::mem::take(draws), std::mem::take(draw_model));
    draws.extend(order.iter().map(|&i| old_draws[i]));
    draw_model.extend(order.iter().map(|&i| old_model[i]));
    let mut out = Vec::with_capacity(indices.len());
    let mut place = |b: &mut Batch| {
        let r = b.first_index as usize..(b.first_index as usize + b.index_count as usize);
        let src = indices.get(r).unwrap_or(&[]);
        b.first_index = out.len() as u32;
        b.index_count = src.len() as u32;
        out.extend_from_slice(src);
    };
    for (b, _) in draws.iter_mut().chain(sky_draws.iter_mut()) {
        place(b);
    }
    for m in blended.iter_mut() {
        for (b, _) in m.draws.iter_mut() {
            place(b);
        }
    }
    out
}

fn model_vertex_ranges(mesh: &SceneMesh) -> Vec<(u32, Vec<GpuVertex>)> {
    mesh.models
        .iter()
        .map(|m| {
            let idx = mesh
                .indices
                .get(m.first_index as usize..m.end_index as usize)
                .unwrap_or(&[]);
            let lo = idx.iter().copied().min();
            let hi = idx.iter().copied().max();
            match (lo, hi) {
                (Some(lo), Some(hi)) if (hi as usize) < mesh.vertices.len() => {
                    (lo, mesh.vertices[lo as usize..=hi as usize].to_vec())
                }
                _ => (0, Vec::new()),
            }
        })
        .collect()
}

/// The axis-aligned box around the eight corners of `b` moved by `a` (an infinite box stays infinite).
fn transformed_bounds(a: Affine3A, b: (Vec3, Vec3)) -> (Vec3, Vec3) {
    if !(b.0.is_finite() && b.1.is_finite()) {
        return b;
    }
    let (mut lo, mut hi) = (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY));
    for k in 0..8 {
        let c = Vec3::new(
            if k & 1 == 0 { b.0.x } else { b.1.x },
            if k & 2 == 0 { b.0.y } else { b.1.y },
            if k & 4 == 0 { b.0.z } else { b.1.z },
        );
        let p = a.transform_point3(c);
        lo = lo.min(p);
        hi = hi.max(p);
    }
    (lo, hi)
}

impl fmt::Debug for GpuScene {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GpuScene")
            .field("stats", &self.stats)
            .finish()
    }
}

/// Timings of one viewer run, milliseconds.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct FrameTimings {
    /// World parse (FMT_DAT85) of the file bytes.
    pub parse_ms: f64,
    /// CPU scene build: vertices, indices, buckets, lightmap unpacking.
    pub scene_build_ms: f64,
    /// ROM texture reads and DTX decoding.
    pub texture_decode_ms: f64,
    /// GPU resource creation and uploads.
    pub upload_ms: f64,
    /// One frame on the GPU (submit to completion), without the read-back.
    pub gpu_frame_ms: f64,
}

/// A read-back frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl FrameImage {
    pub fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
        let o = ((y * self.width + x) * 4) as usize;
        [
            self.rgba[o],
            self.rgba[o + 1],
            self.rgba[o + 2],
            self.rgba[o + 3],
        ]
    }

    /// The exact-lane hash of the frame's texels ([`crate::texel_hash`], docs/RENDER_DETERMINISM_CONTRACT.md).
    pub fn texel_hash(&self) -> [u8; 32] {
        crate::determinism::texel_hash(self.width, self.height, &self.rgba)
    }

    /// Writes a PNG.
    pub fn save_png(&self, path: &Path) -> Result<(), RenderError> {
        if let Some(dir) = path.parent() {
            if !dir.as_os_str().is_empty() {
                std::fs::create_dir_all(dir).map_err(|e| RenderError::Image(e.to_string()))?;
            }
        }
        image::save_buffer_with_format(
            path,
            &self.rgba,
            self.width,
            self.height,
            image::ColorType::Rgba8,
            image::ImageFormat::Png,
        )
        .map_err(|e| RenderError::Image(e.to_string()))
    }
}

/// A second handle on the same device and queue (wgpu handles are reference-counted), for model uploads on loader
/// threads. The adapter's instance, adapter and info are shared too.
impl Clone for GpuContext {
    fn clone(&self) -> GpuContext {
        GpuContext {
            instance: self.instance.clone(),
            adapter: self.adapter.clone(),
            device: self.device.clone(),
            queue: self.queue.clone(),
            info: self.info.clone(),
        }
    }
}

impl WorldRenderer {
    /// A handle that uploads models with this renderer's model pipelines on any thread ([`crate::ModelUploader`]).
    pub fn model_uploader(&self, ctx: &GpuContext) -> crate::ModelUploader {
        crate::ModelUploader::new(ctx.clone(), self.models.clone())
    }

    /// A new instance of an uploaded model sharing its GPU mesh, textures and passes
    /// ([`ModelPipelines::instantiate`]).
    pub fn instantiate_model(&self, ctx: &GpuContext, template: &ModelInstance) -> ModelInstance {
        self.models.instantiate(ctx, template)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_attempt_without_the_fallback_takes_no_software_adapter() {
        use wgpu::DeviceType as D;
        for kind in [D::DiscreteGpu, D::IntegratedGpu, D::VirtualGpu, D::Other] {
            assert!(takes_adapter(kind, false), "{kind:?}");
            assert!(takes_adapter(kind, true), "{kind:?}");
        }
        assert!(!takes_adapter(D::Cpu, false));
        assert!(takes_adapter(D::Cpu, true));
    }

    #[test]
    fn a_refused_device_goes_on_to_the_next_attempt() {
        let attempts = auto_attempts();
        let mut seen = Vec::new();
        // the default backends find an adapter whose device is refused, DX12 has none, Vulkan works
        let got = first_working(&attempts, |b, fallback| {
            seen.push((b, fallback));
            match seen.len() {
                1 => Err("device request failed: limits".to_string()),
                2 => Err("no adapter".to_string()),
                _ => Ok(b),
            }
        });
        assert_eq!(got, Ok(wgpu::Backends::VULKAN));
        assert_eq!(seen.len(), 3);
        let all = first_working(&attempts, |_, _| Err::<(), _>("x".to_string()));
        assert_eq!(
            all,
            Err("default backends: x; dx12: x; vulkan: x; software fallback: x".to_string())
        );
    }

    #[test]
    fn requested_backends_try_hardware_then_their_software_adapter() {
        let dx = wgpu::Backends::DX12;
        assert_eq!(
            headless_attempts(AdapterChoice::Backends(dx)),
            vec![
                ("requested backends", dx, false),
                ("requested backends, software", dx, true)
            ]
        );
        assert_eq!(
            headless_attempts(AdapterChoice::Fallback),
            vec![("software fallback", wgpu::Backends::all(), true)]
        );
        assert_eq!(headless_attempts(AdapterChoice::Auto).len(), 4);
    }
}
