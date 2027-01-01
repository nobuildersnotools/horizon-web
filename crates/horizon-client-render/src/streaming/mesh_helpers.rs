//! Section meshing in workers whose memory is their own (`horizon_os::helpers`), for the browser
//! build opened from disk, which can't share its memory with a pool.
//!
//! A helper rebuilds the block models from the same files as the page, and takes from the page
//! what the page changed or is slow to parse: the block facts and the biomes' colours. It then
//! answers jobs (`mesh_wire`), each a section and what surrounds it.
use super::{
    WorkerContext,
    mesh_job::{Faces, mesh_section},
    mesh_wire,
};
use crate::{
    assets::{Assets, RenderAssets},
    biome::Biomes,
    light::LightTables,
    mesher::{MeshScratch, MeshTables, SectionMesh},
    models,
};
use horizon_assets::resource_source::ResourceRoot;
use horizon_client_core::Result;
use horizon_items::blocks::BlockFacts;
use std::sync::Arc;

/// What precedes a message's bytes: a section to mesh, or new biomes.
const JOB: u8 = 0;
const BIOMES: u8 = 1;

/// Tells the page's sprite layers from a helper's: a mesh names sprites by layer, so both must
/// have laid them out alike.
pub fn fingerprint(render: &RenderAssets) -> u64 {
    let mut hash = 0xCBF2_9CE4_8422_2325u64;
    let mut add = |bytes: &[u8]| {
        for &b in bytes {
            hash = (hash ^ u64::from(b)).wrapping_mul(0x100_0000_01B3);
        }
    };
    for (name, layer) in &render.sprite_layers {
        add(name.as_bytes());
        add(&layer.to_le_bytes());
    }
    for &translucent in &render.translucent_layers {
        add(&[u8::from(translucent)]);
    }
    hash
}

/// A helper's own state.
pub struct MeshHelper {
    context: WorkerContext,
    faces: Faces,
    scratch: MeshScratch,
    spare: SectionMesh,
}
impl MeshHelper {
    /// Builds the tables from `root`'s files, and the page's `facts` (`BlockFacts::to_bytes`) and
    /// `biomes` (`Biomes::mesh_bytes`). Fails when its sprites don't match the page's `expected`
    /// [`fingerprint`].
    pub fn load(root: &ResourceRoot, facts: &[u8], biomes: &[u8], expected: u64) -> Result<Self> {
        let assets = Arc::new(Assets::load(root.prepared())?);
        let render = Arc::new(assets.reload_for_meshing(root)?);
        let found = fingerprint(&render);
        if found != expected {
            return Err(format!("its sprites differ ({found:x}, not {expected:x})").into());
        }
        let facts = BlockFacts::from_bytes(facts, &assets.registry)?;
        let visibility = models::load_visibility(root.prepared(), &assets.registry)?;
        let tables = MeshTables::new(&assets, &render, &facts, visibility, None)?
            .with_polytone_colormaps(root.source(), &assets.registry);
        Ok(Self {
            context: WorkerContext {
                tables: Arc::new(tables),
                biomes: Arc::new(Biomes::from_mesh_bytes(biomes)?),
                // Lights nothing.
                light: Arc::new(LightTables::new(&facts)),
                hidden_states: Arc::from([]),
                part_tables: Default::default(),
                assets,
                render,
            },
            faces: None,
            scratch: MeshScratch::default(),
            spare: SectionMesh::default(),
        })
    }
    /// The answer to a message: a section's mesh, or nothing.
    pub fn answer(&mut self, message: &[u8]) -> Vec<u8> {
        match message.split_first() {
            // Its number alone when it can't be read: the page then does without this helper.
            Some((&JOB, job)) => self
                .mesh(job)
                .unwrap_or_else(|| job.iter().take(4).copied().collect()),
            Some((&BIOMES, biomes)) => {
                match Biomes::from_mesh_bytes(biomes) {
                    Ok(biomes) => self.context.biomes = Arc::new(biomes),
                    Err(e) => log::error!("Horizon: a mesh helper's biomes: {e}"),
                }
                Vec::new()
            }
            _ => Vec::new(),
        }
    }
    fn mesh(&mut self, job: &[u8]) -> Option<Vec<u8>> {
        let job = mesh_wire::read_job(job)?;
        job.switches.set();
        let mesh = mesh_section(
            &self.context,
            &job.settings,
            &mut self.faces,
            &mut self.scratch,
            &job.region,
            &[],
            job.head.sy,
            std::mem::take(&mut self.spare),
        );
        let bytes = mesh_wire::write_mesh(job.head.id, &mesh);
        self.spare = mesh;
        Some(bytes)
    }
}

/// Appends a job's message.
pub(super) fn job_message(
    to: &mut Vec<u8>,
    head: mesh_wire::Head,
    settings: &super::MeshSettings,
    region: &crate::mesher::Region,
) {
    mesh_wire::write_job(to, JOB, head, settings, region);
}
/// The message that gives a helper other biomes.
#[cfg(target_arch = "wasm32")]
pub(super) fn biomes_message(biomes: &Biomes) -> Vec<u8> {
    let mut message = vec![BIOMES];
    message.extend(biomes.mesh_bytes());
    message
}

/// A helper's setup: the resource folder, the packs over it (bottom first), and the page's tables.
#[derive(serde::Serialize, serde::Deserialize)]
pub struct Setup {
    pub vanilla: String,
    pub packs: Vec<String>,
    pub fingerprint: u64,
}
impl Setup {
    /// This and the tables' bytes, for [`Setup::read`].
    pub fn write(&self, facts: &[u8], biomes: &[u8]) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        for part in [&serde_json::to_vec(self)?[..], biomes, facts] {
            out.extend_from_slice(&(part.len() as u64).to_le_bytes());
            out.extend_from_slice(part);
        }
        Ok(out)
    }
    /// The setup, the facts and the biomes.
    pub fn read(bytes: &[u8]) -> Result<(Self, &[u8], &[u8])> {
        let mut rest = bytes;
        let mut part = || {
            let (len, after) = rest.split_first_chunk::<8>()?;
            let (part, after) = after.split_at_checked(u64::from_le_bytes(*len) as usize)?;
            rest = after;
            Some(part)
        };
        let (Some(setup), Some(biomes), Some(facts)) = (part(), part(), part()) else {
            return Err("a mesh helper's setup was cut short".into());
        };
        Ok((serde_json::from_slice(setup)?, facts, biomes))
    }
}

/// What the game runs in a helper (`horizon_os::helpers::on_start`).
#[cfg(target_arch = "wasm32")]
pub fn start(
    _name: &str,
    setup: &[u8],
) -> std::result::Result<horizon_os::helpers::Answer, String> {
    let load = || -> Result<MeshHelper> {
        let (setup, facts, biomes) = Setup::read(setup)?;
        let vanilla = std::path::Path::new(&setup.vanilla);
        let mut root = ResourceRoot::directory(vanilla.to_path_buf());
        if !setup.packs.is_empty() {
            let folder = horizon_os::env::current_dir()?.join("resourcepacks");
            let all = crate::packs::discover(vanilla, &folder);
            let enabled = crate::packs::enabled(&all, &setup.packs);
            let source = crate::packs::resources(root.source().clone(), &enabled)?;
            let cache = horizon_os::env::temp_dir().join("mesh-helper");
            root = ResourceRoot::new(vanilla.to_path_buf(), cache, source);
        }
        MeshHelper::load(&root, facts, biomes, setup.fingerprint)
    };
    let mut helper = load().map_err(|e| e.to_string())?;
    Ok(Box::new(move |message| helper.answer(message)))
}
