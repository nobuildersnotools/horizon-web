//! A mesh job and its answer as flat bytes, for a worker whose memory is its own
//! (`horizon_os::helpers`): the browser build opened from disk can't share its memory. Both ends
//! are the same program, so numbers are the machine's own and there is no version.
//!
//! A job carries only what the mesher reads (`Mesher::mesh_reusing`): of the 3x3 columns, the
//! section it meshes and those right above and below it, with their biomes and light.
use super::MeshSettings;
use crate::{
    chunk::{Chunk, ColumnLayout, FullLight, Light, NibbleRows, Section},
    graphics::LeafCullingMode,
    mesher::{Region, SectionMesh},
};
#[cfg(target_arch = "wasm32")]
use crate::{ghost_blocks::DrawnRegion, mesher::ModelData};
use bytemuck::Pod;
use horizon_core::{
    biome::BiomeZoom,
    paletted::{Kind, PalettedContainer, Strategy},
};
use horizon_optifine::better_grass::Mode;
use std::sync::Arc;

/// What a job is about: which section, and the number the page knows it by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Head {
    pub id: u32,
    pub x: i32,
    pub sy: i32,
    pub z: i32,
}

#[derive(Default)]
struct Out(Vec<u8>);
impl Out {
    fn put<T: Pod>(&mut self, value: T) {
        self.0.extend_from_slice(bytemuck::bytes_of(&value));
    }
    fn list<T: Pod>(&mut self, values: &[T]) {
        self.put(values.len() as u32);
        self.0.extend_from_slice(bytemuck::cast_slice(values));
    }
}

/// Reads what `Out` wrote; `None` once the bytes don't hold it.
struct In<'a>(&'a [u8]);
impl In<'_> {
    fn bytes(&mut self, len: usize) -> Option<&[u8]> {
        let (head, rest) = self.0.split_at_checked(len)?;
        self.0 = rest;
        Some(head)
    }
    fn get<T: Pod>(&mut self) -> Option<T> {
        self.bytes(size_of::<T>()).map(bytemuck::pod_read_unaligned)
    }
    fn flag(&mut self) -> Option<bool> {
        self.get::<u8>().map(|v| v != 0)
    }
    /// Into `out`, whose buffer is kept.
    fn list_into<T: Pod>(&mut self, out: &mut Vec<T>) -> Option<()> {
        let len = self.get::<u32>()? as usize;
        let bytes = self.bytes(len.checked_mul(size_of::<T>())?)?;
        out.clear();
        // The bytes may not be aligned for `T`.
        out.resize(len, T::zeroed());
        bytemuck::cast_slice_mut::<T, u8>(out).copy_from_slice(bytes);
        Some(())
    }
    fn list<T: Pod>(&mut self) -> Option<Vec<T>> {
        let mut out = Vec::new();
        self.list_into(&mut out)?;
        Some(out)
    }
}

/// With its strategy: a server's biomes may be a biome per block or per 4x4x4 cell.
fn put_container(out: &mut Out, container: &PalettedContainer) {
    let Strategy { kind, global_bits } = container.strategy();
    out.put([
        match kind {
            Kind::Blocks => 0,
            Kind::Biomes => 1,
            Kind::BlockBiomes => 2,
        },
        global_bits,
    ]);
    let (bits, palette, words) = container.to_wire();
    out.put(bits);
    out.list(&palette);
    out.list(&words);
}
fn container(input: &mut In) -> Option<PalettedContainer> {
    let [kind, global_bits] = input.get::<[u8; 2]>()?;
    let kind = match kind {
        0 => Kind::Blocks,
        1 => Kind::Biomes,
        2 => Kind::BlockBiomes,
        _ => return None,
    };
    let strategy = Strategy { kind, global_bits };
    let bits = input.get()?;
    let (palette, words) = (input.list()?, input.list()?);
    PalettedContainer::from_wire(strategy, bits, palette, words).ok()
}

fn put_rows(out: &mut Out, rows: &NibbleRows) {
    let (bits, words) = rows.words();
    out.put(bits);
    out.list(words);
}
fn rows(input: &mut In) -> Option<NibbleRows> {
    let bits = input.get()?;
    NibbleRows::from_words(bits, input.list()?)
}

fn put_light(out: &mut Out, light: &Light) {
    match light {
        Light::Uniform(v) => out.put([0u8, *v]),
        Light::Sky(sky, block) => {
            out.put([1u8, *block]);
            put_rows(out, sky);
        }
        Light::Block(block, sky) => {
            out.put([2u8, *sky]);
            put_rows(out, block);
        }
        Light::Full(full) => {
            out.put([3u8, 0]);
            put_rows(out, &full.sky);
            put_rows(out, &full.block);
        }
    }
}
fn light(input: &mut In) -> Option<Light> {
    let [kind, other] = input.get::<[u8; 2]>()?;
    Some(match kind {
        0 => Light::Uniform(other),
        1 => Light::Sky(rows(input)?, other),
        2 => Light::Block(rows(input)?, other),
        3 => Light::Full(Box::new(FullLight {
            sky: rows(input)?,
            block: rows(input)?,
        })),
        _ => return None,
    })
}

/// Whether a helper can mesh this: jobs don't carry a shader pack's block layers, a table of every
/// state, nor mods' block entity data. Many ghost blocks would be drawn into the region on the
/// page's thread first.
#[cfg(target_arch = "wasm32")]
pub(super) fn carries(
    settings: &MeshSettings,
    model_data: &ModelData,
    region: &DrawnRegion,
) -> bool {
    !settings.shader_pack
        && settings.translucent_layers.is_empty()
        && model_data.is_empty()
        && region.drawn_inline()
}

/// Appends `kind`, then a job's bytes for [`read_job`].
pub(super) fn write_job(
    to: &mut Vec<u8>,
    kind: u8,
    head: Head,
    settings: &MeshSettings,
    region: &Region,
) {
    let mut out = Out(std::mem::take(to));
    out.put(kind);
    out.put([head.id as i32, head.x, head.sy, head.z]);
    out.put(settings.zoom.seed());
    out.put(settings.blend_radius);
    out.put([
        u8::from(settings.nether),
        u8::from(settings.shader_pack_lighting),
        u8::from(settings.separate_ao),
        u8::from(settings.looks),
        u8::from(settings.ray_looks),
        u8::from(settings.defer),
        u8::from(settings.distant),
        u8::from(settings.merge_distant),
        u8::from(settings.smooth_lighting),
        u8::from(settings.cutout_leaves),
        u8::from(settings.opaque_ice),
        u8::from(settings.flat_light),
        match settings.better_grass_mode {
            Mode::Auto => 0,
            Mode::Off => 1,
            Mode::Fast => 2,
            Mode::Fancy => 3,
        },
    ]);
    let leaves = LeafCullingMode::ALL
        .iter()
        .position(|&mode| mode == settings.leaf_culling);
    out.put(leaves.unwrap_or_default() as u8);
    // The switches the renderer sets for the whole program.
    out.put([
        u8::from(crate::mesher::packed::packing()),
        u8::from(crate::mesher::meshlet::packing_meshlets()),
        u8::from(crate::mesher::grouping_parts()),
        u8::from(crate::mesher::greedy_meshing()),
        u8::from(crate::mesher::packed::greedy_decodable()),
        u8::from(crate::mesher::narrow::narrowing()),
        u8::from(crate::mesher::narrow::sourcing()),
    ]);
    for chunk in region.iter().flatten() {
        let Some(chunk) = chunk else {
            out.put(0u8);
            continue;
        };
        out.put(1u8);
        let layout = chunk.layout();
        out.put([chunk.x, chunk.z, layout.min_y(), layout.height()]);
        for sy in head.sy - 1..=head.sy + 1 {
            let section = usize::try_from(sy).ok().and_then(|i| chunk.sections.get(i));
            out.put(u8::from(section.is_some()));
            if let Some(section) = section {
                put_container(&mut out, &section.blocks);
                put_container(&mut out, &section.biomes);
                put_light(&mut out, &section.light);
            }
        }
    }
    *to = out.0;
}

thread_local! {
    static GREEDY_VETO: std::cell::RefCell<crate::mesher::packed::GreedyVeto> =
        std::cell::RefCell::default();
}

/// The mesher's switches for the whole program, which a helper sets to the page's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Switches {
    packing: bool,
    meshlets: bool,
    grouped: bool,
    greedy: bool,
    greedy_decodable: bool,
    narrow: bool,
    sourced: bool,
}
impl Switches {
    pub fn set(self) {
        crate::mesher::packed::pack_quads(self.packing);
        crate::mesher::meshlet::pack_meshlets(self.meshlets);
        crate::mesher::group_parts(self.grouped);
        crate::mesher::set_greedy_meshing(self.greedy);
        // A helper has no views of its own: this stands for the page's.
        GREEDY_VETO.with(|veto| veto.borrow_mut().set(!self.greedy_decodable));
        crate::mesher::narrow::narrow_quads(self.narrow);
        crate::mesher::narrow::source_quads(self.sourced);
    }
}

/// A job as [`read_job`] reads it.
pub(super) struct MeshJob {
    pub head: Head,
    pub settings: MeshSettings,
    pub switches: Switches,
    pub region: Region,
}

/// What [`write_job`] wrote after the kind; `None` for bytes it didn't write.
pub(super) fn read_job(bytes: &[u8]) -> Option<MeshJob> {
    let input = &mut In(bytes);
    let [id, x, sy, z] = input.get::<[i32; 4]>()?;
    let head = Head {
        id: id as u32,
        x,
        sy,
        z,
    };
    let zoom = BiomeZoom::new(input.get()?);
    let blend_radius = input.get()?;
    let [
        nether,
        shader_pack_lighting,
        separate_ao,
        looks,
        ray_looks,
        defer,
        distant,
        merge_distant,
        smooth_lighting,
        cutout_leaves,
        opaque_ice,
        flat_light,
        grass,
    ] = input.get::<[u8; 13]>()?;
    let settings = MeshSettings {
        nether: nether != 0,
        shader_pack_lighting: shader_pack_lighting != 0,
        separate_ao: separate_ao != 0,
        shader_pack: false,
        looks: looks != 0,
        ray_looks: ray_looks != 0,
        defer: defer != 0,
        distant: distant != 0,
        merge_distant: merge_distant != 0,
        zoom,
        blend_radius,
        smooth_lighting: smooth_lighting != 0,
        cutout_leaves: cutout_leaves != 0,
        better_grass_mode: match grass {
            0 => Mode::Auto,
            1 => Mode::Off,
            2 => Mode::Fast,
            3 => Mode::Fancy,
            _ => return None,
        },
        opaque_ice: opaque_ice != 0,
        flat_light: flat_light != 0,
        translucent_layers: Arc::from([]),
        block_layers: Arc::default(),
        leaf_culling: *LeafCullingMode::ALL.get(usize::from(input.get::<u8>()?))?,
    };
    let [
        packing,
        meshlets,
        grouped,
        greedy,
        greedy_decodable,
        narrow,
        sourced,
    ] = input.get::<[u8; 7]>()?;
    let switches = Switches {
        packing: packing != 0,
        meshlets: meshlets != 0,
        grouped: grouped != 0,
        greedy: greedy != 0,
        greedy_decodable: greedy_decodable != 0,
        narrow: narrow != 0,
        sourced: sourced != 0,
    };
    let mut region = Region::default();
    for slot in region.iter_mut().flatten() {
        if !input.flag()? {
            continue;
        }
        let [x, z, min_y, height] = input.get::<[i32; 4]>()?;
        let mut chunk = Chunk::with_layout(x, z, ColumnLayout::new(min_y, height).ok()?);
        for sy in head.sy - 1..=head.sy + 1 {
            if !input.flag()? {
                continue;
            }
            let section = Section {
                blocks: container(input)?,
                biomes: container(input)?,
                light: light(input)?,
            };
            *chunk.sections.get_mut(usize::try_from(sy).ok()?)? = Arc::new(section);
        }
        *slot = Some(Arc::new(chunk));
    }
    input.0.is_empty().then_some(MeshJob {
        head,
        settings,
        switches,
        region,
    })
}

/// A section's mesh as bytes, for [`read_mesh`].
pub(super) fn write_mesh(id: u32, mesh: &SectionMesh) -> Vec<u8> {
    let mut out = Out(Vec::with_capacity(
        256 + size_of_val(&mesh.solid[..])
            + size_of_val(&mesh.translucent[..])
            + size_of_val(&mesh.packed[..])
            + size_of_val(&mesh.translucent_packed[..]),
    ));
    out.put(id);
    out.put(mesh.visibility);
    out.put([
        u8::from(mesh.packed_far),
        u8::from(mesh.keep),
        u8::from(mesh.deferred),
        u8::from(mesh.narrow),
        u8::from(mesh.narrow_sourced),
    ]);
    let bounds = mesh.bounds.map(|b| b.map(|v| v.to_array()));
    out.put(u8::from(bounds.is_some()));
    out.put(bounds.unwrap_or_default());
    mesh.sides.write(&mut out.0);
    out.list(&mesh.solid);
    out.list(&mesh.solid_sources);
    out.list(&mesh.translucent);
    out.list(&mesh.translucent_sources);
    out.list(&mesh.solid_looks);
    out.list(&mesh.translucent_looks);
    out.list(&mesh.packed);
    out.list(&mesh.narrow_looks);
    out.list(&mesh.translucent_packed);
    out.list(&mesh.meshlets);
    out.list(&mesh.sprite_layers);
    for blocks in [&mesh.block_entities, &mesh.lights] {
        out.put(blocks.len() as u32);
        for &([x, y, z], state) in blocks {
            out.put([x, y, z, state as i32]);
        }
    }
    out.0
}

/// The number of the job a mesh answers.
pub(super) fn mesh_id(bytes: &[u8]) -> Option<u32> {
    In(bytes).get()
}

/// What [`write_mesh`] wrote, into `recycled`'s buffers.
pub(super) fn read_mesh(bytes: &[u8], recycled: SectionMesh) -> Option<SectionMesh> {
    let input = &mut In(bytes);
    let mut mesh = recycled;
    input.get::<u32>()?;
    mesh.visibility = input.get()?;
    let [packed_far, keep, deferred, narrow, sourced] = input.get::<[u8; 5]>()?;
    (mesh.packed_far, mesh.keep, mesh.deferred) = (packed_far != 0, keep != 0, deferred != 0);
    (mesh.narrow, mesh.narrow_sourced) = (narrow != 0, sourced != 0);
    let bounded = input.flag()?;
    let bounds = input.get::<[[f32; 3]; 2]>()?;
    mesh.bounds = bounded.then(|| bounds.map(glam::Vec3::from_array));
    mesh.sides = crate::mesher::Sides::read(input.bytes(crate::mesher::Sides::BYTES)?)?;
    input.list_into(&mut mesh.solid)?;
    input.list_into(&mut mesh.solid_sources)?;
    input.list_into(&mut mesh.translucent)?;
    input.list_into(&mut mesh.translucent_sources)?;
    input.list_into(&mut mesh.solid_looks)?;
    input.list_into(&mut mesh.translucent_looks)?;
    input.list_into(&mut mesh.packed)?;
    input.list_into(&mut mesh.narrow_looks)?;
    input.list_into(&mut mesh.translucent_packed)?;
    input.list_into(&mut mesh.meshlets)?;
    input.list_into(&mut mesh.sprite_layers)?;
    mesh.solid_tints.clear();
    mesh.solid_greedy.clear();
    mesh.merge = false;
    for blocks in [&mut mesh.block_entities, &mut mesh.lights] {
        blocks.clear();
        for _ in 0..input.get::<u32>()? {
            let [x, y, z, state] = input.get::<[i32; 4]>()?;
            blocks.push(([x, y, z], state as u32));
        }
    }
    input.0.is_empty().then_some(mesh)
}

#[cfg(test)]
#[path = "mesh_wire_tests.rs"]
mod tests;
