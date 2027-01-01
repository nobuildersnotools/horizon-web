//! The page's side of the mesh helpers: starts them, hands them the streamer's mesh jobs and
//! takes their answers, all in the frame.
use super::{
    Done, Job, Queued, Shared, WorkerContext,
    mesh_helpers::{Setup, biomes_message, fingerprint, job_message},
    mesh_wire::{self, Head},
};
use crate::{biome::Biomes, mesher::MeshTables};
use horizon_client_core::Result;
use horizon_items::blocks::BlockFacts;
use horizon_os::{
    helpers::{Event, Helper, Jobs},
    time::{Duration, Instant},
};
use std::{
    cell::RefCell,
    collections::HashMap,
    sync::{Arc, Weak},
};

/// The jobs a helper is given ahead at first. It gets new ones once a frame, so it needs more
/// than it meshes in one or it idles until the next: how many is the machine's and the
/// display's, so one that ran dry is given twice as many the next time, and one with more than
/// it needs fewer, as what waits in it can't be reordered or taken back.
const DEPTH: usize = 32;
const DEEPEST: usize = 512;
/// Two are far faster than the page takes in their meshes; each holds block models of its own
/// (over 100 MB).
const MOST: usize = 2;
/// How long a frame takes answers, and hands out jobs, each: what is left waits for the next.
const TURN: Duration = Duration::from_millis(3);

struct One {
    helper: Helper,
    ready: bool,
    /// The jobs it was given and has not answered.
    out: usize,
    /// How many of those it may have.
    depth: usize,
    /// Whether it was last given all it may have: if it then runs dry, that was too few.
    filled: bool,
    /// The jobs for its next message.
    jobs: Jobs,
}
impl One {
    /// Follows what it answered since the frame before.
    fn pace(&mut self, answered: usize) {
        if answered == 0 {
            return;
        }
        if self.out == 0 && self.filled {
            self.depth = (self.depth * 2).min(DEEPEST);
        } else if self.out > 0 {
            self.depth = self.depth.min((answered * 3).max(DEPTH));
        }
        self.filled = false;
    }
}
struct Out {
    helper: usize,
    shared: Weak<Shared>,
    job: Queued,
}
struct Helpers {
    /// `None` for one that stopped.
    all: Vec<Option<One>>,
    /// What they were set up from: jobs of other tables are the page's own.
    tables: Arc<MeshTables>,
    biomes: Arc<Biomes>,
    out: HashMap<u32, Out>,
    next: u32,
}

/// The game's files a helper reads, by the start of their path in the resource folder.
const HELD: &[&str] = &[
    "assets/",
    "block-tags.json",
    "facts.json",
    "horizon-resources.json",
    "model-states.json",
    "occlusion.nbt",
    "render-definitions.json",
];
/// Of those, what it doesn't: most of their size.
const NOT_HELD: &[&str] = &[
    "assets/minecraft/font/",
    "assets/minecraft/lang/",
    "assets/minecraft/sounds/",
    "assets/minecraft/texts/",
    "assets/minecraft/textures/gui/",
];

thread_local! {
    static HELPERS: RefCell<Option<Helpers>> = const { RefCell::new(None) };
}

/// Starts helpers for `context`'s tables, ending those of the tables before. The page meshes
/// by itself when they can't start.
pub fn open(context: &WorkerContext, facts: &BlockFacts, vanilla: &str, packs: &[String]) {
    if !horizon_os::helpers::available() {
        return;
    }
    close();
    match start(context, facts, vanilla, packs) {
        Ok(helpers) => HELPERS.with(|h| *h.borrow_mut() = Some(helpers)),
        Err(e) => log::error!("Horizon: no mesh helpers: {e}"),
    }
}

fn start(
    context: &WorkerContext,
    facts: &BlockFacts,
    vanilla: &str,
    packs: &[String],
) -> Result<Helpers> {
    let setup = Setup {
        vanilla: vanilla.to_owned(),
        packs: packs.to_vec(),
        fingerprint: fingerprint(&context.render),
    }
    .write(
        &facts.to_bytes(&context.assets.registry)?,
        &context.biomes.mesh_bytes(),
    )?;
    // The player's own packs, which the page's held files don't have.
    let files = if packs.is_empty() {
        Vec::new()
    } else {
        horizon_os::fs::files_under(horizon_os::env::current_dir()?.join("resourcepacks"))
    };
    // One core is the page's.
    let count = horizon_os::helpers::cores()
        .saturating_sub(1)
        .clamp(1, MOST);
    let all = (0..count)
        .map(|i| {
            let helper = Helper::start(&format!("mesh {i}"), &setup, &files, HELD, NOT_HELD)?;
            Ok(Some(One {
                helper,
                ready: false,
                out: 0,
                depth: DEPTH,
                filled: false,
                jobs: Jobs::default(),
            }))
        })
        .collect::<Result<_>>()?;
    Ok(Helpers {
        all,
        tables: context.tables.clone(),
        biomes: context.biomes.clone(),
        out: HashMap::new(),
        next: 0,
    })
}

/// Ends the helpers; what they were meshing goes back to its queues.
fn close() {
    let helpers = HELPERS.with(|h| h.borrow_mut().take());
    for out in helpers.into_iter().flat_map(|h| h.out.into_values()) {
        requeue(out);
    }
}

fn requeue(out: Out) {
    if let Some(shared) = out.shared.upgrade() {
        horizon_os::sync::lock(&shared.queue)
            .unwrap()
            .pending
            .push(out.job);
    }
}

/// How many mesh jobs the helpers may have, for the work a streamer keeps ahead of them.
pub(super) fn room() -> usize {
    HELPERS.with(|h| {
        h.borrow()
            .as_ref()
            .map_or(0, |h| h.all.iter().flatten().map(|one| one.depth).sum())
    })
}

/// Takes the helpers' answers, and hands them `shared`'s most urgent mesh jobs. What they have
/// no room for is returned, to be queued again once the page has run its own jobs: meshing it
/// here would cost the frame what they are for. Empty when the page is to mesh by itself.
#[must_use]
pub(super) fn exchange(shared: &Arc<Shared>) -> Vec<Queued> {
    let (stopped, held) = HELPERS.with(|h| {
        let mut slot = h.borrow_mut();
        let Some(helpers) = slot.as_mut() else {
            return Default::default();
        };
        let stopped = helpers.take_answers();
        let held = helpers.hand_out(shared);
        if helpers.all.iter().all(Option::is_none) {
            *slot = None;
        }
        (stopped, held)
    });
    stopped.into_iter().for_each(requeue);
    held
}

impl Helpers {
    /// The jobs of the helpers that stopped.
    fn take_answers(&mut self) -> Vec<Out> {
        let mut stopped = Vec::new();
        // Each its share, or a busy one would keep the page from the next.
        let share = TURN / self.all.len().max(1) as u32;
        for (i, slot) in self.all.iter_mut().enumerate() {
            let until = Instant::now() + share;
            let mut answered = 0;
            while let Some(event) = slot.as_ref().and_then(|one| one.helper.take()) {
                match event {
                    Event::Ready(memory) => {
                        log::info!("Horizon: mesh helper {i} is ready ({} MiB)", memory >> 20);
                        slot.as_mut().unwrap().ready = true;
                    }
                    Event::Answer(bytes) => {
                        // Nothing comes back for new biomes.
                        let out = mesh_wire::mesh_id(&bytes).and_then(|id| self.out.remove(&id));
                        let Some(out) = out else {
                            continue;
                        };
                        slot.as_mut().unwrap().out -= 1;
                        answered += 1;
                        if let Some(job) = deliver(&bytes, out) {
                            log::error!("Horizon: mesh helper {i} stopped: it can't read a job");
                            *slot = None;
                            stopped.push(job);
                            stopped
                                .extend(self.out.extract_if(|_, o| o.helper == i).map(|(_, o)| o));
                        }
                        if Instant::now() >= until {
                            break;
                        }
                    }
                    Event::Failed(why) => {
                        log::error!("Horizon: mesh helper {i} stopped: {why}");
                        *slot = None;
                        stopped.extend(self.out.extract_if(|_, o| o.helper == i).map(|(_, o)| o));
                    }
                }
            }
            if let Some(one) = slot {
                one.pace(answered);
            }
        }
        stopped
    }

    fn hand_out(&mut self, shared: &Arc<Shared>) -> Vec<Queued> {
        let context = horizon_os::sync::read(&shared.context).unwrap().clone();
        if !Arc::ptr_eq(&context.tables, &self.tables)
            || !context.hidden_states.is_empty()
            || !context.part_tables.is_empty()
        {
            return Vec::new();
        }
        if !Arc::ptr_eq(&context.biomes, &self.biomes) {
            // In order with the jobs: those sent from now on mesh with it.
            let message = biomes_message(&context.biomes);
            for one in self.all.iter_mut().flatten() {
                one.jobs.push(|to| to.extend_from_slice(&message));
                one.helper.send(&one.jobs);
                one.jobs.clear();
            }
            self.biomes = context.biomes.clone();
        }
        let mut queue = horizon_os::sync::lock(&shared.queue).unwrap();
        let carried = |q: &Queued| {
            matches!(&q.job, Job::Mesh(_, _, _, region, data, _, s)
                if mesh_wire::carries(s, data, region))
        };
        if !queue.pending.iter().any(carried) {
            return Vec::new();
        }
        let until = Instant::now() + TURN;
        let mut held = Vec::new();
        let mut rest = Vec::with_capacity(queue.pending.len());
        while let Some((queued, cancelled)) = queue.pop() {
            // Superseded while it waited: dropped, as the page's own run drops it.
            if cancelled {
                continue;
            }
            let Job::Mesh(x, sy, z, region, data, _, settings) = &queued.job else {
                rest.push(queued);
                continue;
            };
            if !mesh_wire::carries(settings, data, region) {
                rest.push(queued);
                continue;
            }
            // The least busy one. While they start, jobs wait for them.
            let free = (0..self.all.len())
                .filter_map(|i| self.all[i].as_ref().map(|one| (one, i)))
                .filter(|(one, _)| one.ready && one.out < one.depth)
                .min_by_key(|&(one, i)| (one.out, i));
            let Some((_, helper)) = free.filter(|_| Instant::now() < until) else {
                held.push(queued);
                break;
            };
            let head = Head {
                id: self.next,
                x: *x,
                sy: *sy,
                z: *z,
            };
            self.next = self.next.wrapping_add(1);
            let one = self.all[helper].as_mut().unwrap();
            one.jobs
                .push(|to| job_message(to, head, settings, region.drawn()));
            one.out += 1;
            one.filled = one.out == one.depth;
            let out = Out {
                helper,
                shared: Arc::downgrade(shared),
                job: queued,
            };
            self.out.insert(head.id, out);
        }
        // The rest of the mesh jobs wait too, apart from what the page is to run.
        let (mesh, others): (Vec<_>, Vec<_>) = queue.pending.drain().partition(carried);
        held.extend(mesh);
        rest.extend(others);
        queue.pending.extend(rest);
        for one in self.all.iter_mut().flatten() {
            one.helper.send(&one.jobs);
            one.jobs.clear();
        }
        held
    }
}

/// Sends a job's mesh to its streamer; the job itself when the bytes aren't one.
fn deliver(bytes: &[u8], out: Out) -> Option<Out> {
    let shared = out.shared.upgrade()?;
    let Job::Mesh(x, sy, z, _, _, seq, _) = &out.job.job else {
        return None;
    };
    let recycled = horizon_os::sync::lock(&shared.meshes).unwrap().take();
    match mesh_wire::read_mesh(bytes, recycled) {
        Some(mesh) => {
            shared.done.send(Done::Meshed(*x, *sy, *z, mesh, *seq));
            None
        }
        None => Some(out),
    }
}
