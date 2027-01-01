use super::*;
use crate::{
    assets::Assets,
    biome::Biomes,
    chunk::{BIOME_STRATEGY, BLOCK_BIOME_STRATEGY, block_strategy},
    light::LightTables,
    mesher::{MeshScratch, MeshTables},
    models,
    streaming::{
        WorkerContext,
        mesh_helpers::{MeshHelper, Setup, fingerprint, job_message},
        mesh_job::mesh_section,
    },
};
use horizon_items::blocks::BlockFacts;
use horizon_os::fs::PathExt;
use horizon_world::registry::BlockStateId;

const LAYOUT: (i32, i32) = (-64, 384);

fn settings() -> MeshSettings {
    MeshSettings {
        nether: false,
        shader_pack_lighting: false,
        separate_ao: true,
        shader_pack: false,
        looks: true,
        ray_looks: false,
        defer: false,
        distant: false,
        merge_distant: false,
        zoom: BiomeZoom::new(-0x1234_5678_9ABC),
        blend_radius: 2,
        smooth_lighting: true,
        cutout_leaves: true,
        better_grass_mode: Mode::Fancy,
        opaque_ice: true,
        flat_light: true,
        translucent_layers: Arc::from([]),
        block_layers: Arc::default(),
        leaf_culling: LeafCullingMode::Hollow,
    }
}

/// Columns of `states` at random, one missing, with every kind of light and of palette.
fn region(states: &[u32]) -> Region {
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed as usize
    };
    let layout = ColumnLayout::new(LAYOUT.0, LAYOUT.1).unwrap();
    std::array::from_fn(|z| {
        std::array::from_fn(|x| {
            if (z, x) == (2, 0) {
                return None;
            }
            let mut chunk = Chunk::with_layout(x as i32 - 4, z as i32 + 9, layout);
            for (i, section) in chunk.sections.iter_mut().enumerate() {
                // From one state to more than a list palette holds.
                let kinds = [1, 9, 200, states.len()][(i + x) % 4].min(states.len());
                let blocks: [u32; 4096] = std::array::from_fn(|_| match next() % 3 {
                    0 => 0,
                    _ => states[next() % kinds],
                });
                // Per cell, or per block as a 26.4 server sends them.
                let strategy = [BIOME_STRATEGY, BLOCK_BIOME_STRATEGY][i / 4 % 2];
                let biomes: Vec<u32> = (0..strategy.entries())
                    .map(|_| (next() % (1 + i * 3)) as u32 % 60)
                    .collect();
                *section = Arc::new(Section {
                    blocks: Section::from_blocks(&blocks),
                    biomes: PalettedContainer::from_values(strategy, &biomes),
                    light: match (i + z) % 4 {
                        0 => Light::Uniform(0xF0),
                        1 => Light::Sky(
                            NibbleRows::from_layer(&std::array::from_fn(|_| next() as u8)),
                            3,
                        ),
                        2 => Light::Block(
                            NibbleRows::from_layer(&std::array::from_fn(|_| next() as u8)),
                            15,
                        ),
                        _ => Light::full(&std::array::from_fn(|_| next() as u8 & 0x31)),
                    },
                });
            }
            Some(Arc::new(chunk))
        })
    })
}

#[test]
fn a_job_that_was_cut_short_is_refused() {
    let head = Head {
        id: u32::MAX,
        x: -3,
        sy: 0,
        z: 10,
    };
    let mut bytes = Vec::new();
    write_job(&mut bytes, 0, head, &settings(), &region(&[1, 2, 3]));
    let bytes = &bytes[1..];
    assert_eq!(read_job(bytes).unwrap().head, head);
    for len in (0..bytes.len()).step_by(997) {
        assert!(read_job(&bytes[..len]).is_none(), "{len}");
    }
}

/// A section meshed from a job's bytes, and read back from its answer's, is the section meshed
/// here: nothing the mesher reads is missing from the job.
#[test]
fn a_mesh_through_bytes_is_the_mesh() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.local/horizon-client")
        .join(horizon_core::VANILLA_VERSION);
    if !root.join("items.json").fs_exists() {
        return;
    }
    let source = horizon_assets::resource_source::ResourceRoot::directory(root.clone());
    let assets = Arc::new(Assets::load(&root).unwrap());
    let render = Arc::new(assets.reload(&source).unwrap());
    let facts = BlockFacts::load(&root, &assets.registry).unwrap();
    let visibility = models::load_visibility(&root, &assets.registry).unwrap();
    let context = WorkerContext {
        tables: Arc::new(MeshTables::new(&assets, &render, &facts, visibility, None).unwrap()),
        light: Arc::new(LightTables::load(&root, &assets.registry, &facts).unwrap()),
        biomes: Arc::new(Biomes::load(&source).unwrap()),
        hidden_states: Arc::from([]),
        part_tables: Default::default(),
        assets,
        render,
    };
    let registry = &context.assets.registry;
    let states: Vec<u32> = (1..registry.len() as u32)
        .step_by(37)
        .filter(|&id| registry.state(BlockStateId(id)).is_some())
        .collect();
    let region = region(&states);
    // A helper, set up as the page sets one up.
    let setup = Setup {
        vanilla: root.to_str().unwrap().to_owned(),
        packs: Vec::new(),
        fingerprint: fingerprint(&context.render),
    };
    let sent = setup
        .write(
            &facts.to_bytes(registry).unwrap(),
            &context.biomes.mesh_bytes(),
        )
        .unwrap();
    let (setup, facts, biomes) = Setup::read(&sent).unwrap();
    assert!(MeshHelper::load(&source, facts, biomes, setup.fingerprint ^ 1).is_err());
    let mut helper = MeshHelper::load(&source, facts, biomes, setup.fingerprint).unwrap();
    // For a measurement in a browser (web/README.md).
    let written = std::env::var_os("HORIZON_MESH_HELPER_OUT").map(std::path::PathBuf::from);
    if let Some(out) = &written {
        horizon_os::fs::write(out.join("setup.bin"), &sent).unwrap();
    }
    let (mut faces, mut scratch) = (None, MeshScratch::default());
    let mut quads = 0;
    // The first and last sections have nothing below or above them.
    for sy in [0, 1, 2, 3, 12, 22, 23] {
        let head = Head {
            id: 7 + sy as u32,
            x: -3,
            sy,
            z: 10,
        };
        let here = mesh_section(
            &context,
            &settings(),
            &mut faces,
            &mut scratch,
            &region,
            &[],
            sy,
            SectionMesh::default(),
        );
        let mut job = Vec::new();
        job_message(&mut job, head, &settings(), &region);
        if let Some(out) = &written {
            horizon_os::fs::write(out.join(format!("job{sy}.bin")), &job).unwrap();
        }
        let (here, there) = (write_mesh(head.id, &here), helper.answer(&job));
        same(&here, &there, sy);
        assert_eq!(mesh_id(&there), Some(head.id));
        // Over another mesh's buffers, as the page reads it.
        let read = read_mesh(&there, SectionMesh::default()).unwrap();
        let read = read_mesh(&there, read).unwrap();
        assert!(write_mesh(head.id, &read) == here, "section {sy} read back");
        assert!(read_mesh(&there[..there.len() - 1], SectionMesh::default()).is_none());
        quads += read.solid.len() / 4 + read.translucent.len() / 4;
    }
    assert!(quads > 1000, "{quads} quads");
}

/// Containers of every kind survive the trip.
#[test]
fn containers_survive() {
    for kinds in [1u32, 2, 9, 16, 17, 200, 300] {
        let blocks: [u32; 4096] = std::array::from_fn(|i| i as u32 % kinds);
        let blocks = Section::from_blocks(&blocks);
        let mut out = Out::default();
        put_container(&mut out, &blocks);
        let (bits, palette, words) = blocks.to_wire();
        let read = PalettedContainer::from_wire(block_strategy(), bits, palette, words.to_vec());
        assert!(
            read.is_ok(),
            "{kinds} blocks at {bits} bits: {:?}",
            read.err()
        );
        assert!(container(&mut In(&out.0)) == Some(blocks), "{kinds}");
    }
    for kinds in [1u32, 2, 8, 9, 60] {
        let biomes: [u32; 64] = std::array::from_fn(|i| i as u32 % kinds);
        let biomes = PalettedContainer::from_values(BIOME_STRATEGY, &biomes);
        let mut out = Out::default();
        put_container(&mut out, &biomes);
        let (bits, palette, words) = biomes.to_wire();
        let read = PalettedContainer::from_wire(BIOME_STRATEGY, bits, palette, words.to_vec());
        assert!(
            read.is_ok(),
            "{kinds} biomes at {bits} bits: {:?}",
            read.err()
        );
        assert!(container(&mut In(&out.0)) == Some(biomes), "{kinds}");
    }
}

/// Names the first thing in which two meshes' bytes differ.
fn same(here: &[u8], there: &[u8], sy: i32) {
    if here == there {
        return;
    }
    let read = |bytes| read_mesh(bytes, SectionMesh::default()).unwrap();
    let (a, b) = (read(here), read(there));
    let lens = |m: &SectionMesh| {
        [
            m.solid.len(),
            m.translucent.len(),
            m.solid_looks.len(),
            m.sprite_layers.len(),
            m.block_entities.len(),
            m.lights.len(),
        ]
    };
    assert_eq!(lens(&a), lens(&b), "section {sy}");
    for (what, a, b) in [
        ("solid", &a.solid, &b.solid),
        ("translucent", &a.translucent, &b.translucent),
    ] {
        let differ: Vec<_> = (0..a.len())
            .filter(|&i| bytemuck::bytes_of(&a[i]) != bytemuck::bytes_of(&b[i]))
            .collect();
        if let Some(&i) = differ.first() {
            panic!(
                "section {sy}: {} of {} {what} vertices, first {i}: {:?}, not {:?}",
                differ.len(),
                a.len(),
                b[i],
                a[i]
            );
        }
    }
    panic!("section {sy} differs beside its vertices");
}
