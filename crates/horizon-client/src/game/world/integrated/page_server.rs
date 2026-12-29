//! The integrated server of a page that can't share its memory (`horizon_os::helpers`): a second
//! instance of the game in a worker of its own, which runs the world as the server thread does
//! elsewhere. The two send each other the connection's bytes and, beside them, what they
//! otherwise read of each other through [`Flags`].
//!
//! The page keeps the world's files: it hands them over at the start, and takes back what the
//! server writes (web/main.js). A closure can't cross, so `Integrated::call` answers nothing here;
//! what the window needs of the server has a message instead ([`Ask`]).
use super::*;
use horizon_client::{crash::INTEGRATED_SERVER_THREAD, level_loading::ServerLoadView};
use horizon_os::helpers::{self, Event, Helper, Jobs};
use horizon_protocol::packets::login::Property;
use std::io::{Read as _, Write as _};

/// The page's thread that carries the messages (`fibers.rs` names it too).
const BRIDGE: &str = "horizon-server-bridge";

/// The game's files the server never reads: most of their size.
const NOT_HELD: &[&str] = &[
    "assets/minecraft/sounds/",
    "assets/minecraft/lang/",
    "assets/minecraft/texts/",
    "assets/minecraft/shaders/",
];

/// How often each side looks at what the other should know, in milliseconds.
const LOOK: f64 = 10.0;
/// How often the server tells its status, unless a load is shown.
const STATUS_EVERY: Duration = Duration::from_millis(50);
/// How often the server's options are read for the window (`Integrated::options`).
const OPTIONS_EVERY: Duration = Duration::from_millis(500);
/// The most of the connection in one message.
const MOST: usize = 1 << 20;

/// What precedes a message's bytes.
const NET: u8 = 0;
const SAID: u8 = 1;

/// What the window asks of its server.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub(in crate::game) enum Ask {
    State(State),
    Stop,
    CancelUpgrade,
    Pregen(bool),
    WorldOptions(
        super::super::lan_screen::Snapshot,
        super::super::lan_screen::Snapshot,
    ),
}

/// The window's half of [`Flags`].
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub(in crate::game) struct State {
    paused: bool,
    render_distance: i32,
    simulation_distance: i32,
    entity_distance: u32,
    debug_at: Option<(String, [i32; 3], bool)>,
}
impl State {
    fn of(flags: &Flags) -> Self {
        Self {
            paused: flags.paused.load(Ordering::Relaxed),
            render_distance: flags.render_distance.load(Ordering::Relaxed),
            simulation_distance: flags.simulation_distance.load(Ordering::Relaxed),
            entity_distance: flags.entity_distance.load(Ordering::Relaxed),
            debug_at: horizon_os::sync::lock(&flags.debug_at)
                .ok()
                .and_then(|at| at.map(|(dim, feet, map)| (dim.id().to_owned(), feet, map))),
        }
    }
    fn set(self, flags: &Flags) {
        flags.paused.store(self.paused, Ordering::Relaxed);
        flags
            .render_distance
            .store(self.render_distance, Ordering::Relaxed);
        flags
            .simulation_distance
            .store(self.simulation_distance, Ordering::Relaxed);
        flags
            .entity_distance
            .store(self.entity_distance, Ordering::Relaxed);
        if let Ok(mut at) = horizon_os::sync::lock(&flags.debug_at) {
            *at = self
                .debug_at
                .map(|(dim, feet, map)| (Dim::from_id(&dim), feet, map));
        }
    }
}

/// What the server tells its window.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
enum Told {
    /// The world is open: its name.
    Ready(String),
    Status(Box<Status>),
    /// The shared world's join code, or why it isn't shared.
    Shared(std::result::Result<String, String>),
    /// The server ended, and why if it failed. Its files came before.
    Finished(Option<OpenFailure>),
}

/// The server's half of [`Flags`].
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
struct Status {
    tick_ms: u32,
    saving: bool,
    published: u16,
    options: Option<ServerOptions>,
    debug: super::super::debug_lines::ServerDebug,
    load: horizon_client::level_loading::ServerLoad,
    /// `UpgradeProgress`: whether the file fixers run, and how far they are.
    fixing: bool,
    fixed: [i32; 2],
}

/// [`Launch`] as bytes, with what the server's own process would know of the window's.
#[derive(serde::Serialize, serde::Deserialize)]
struct Setup {
    folder: String,
    name: Option<String>,
    seed: Option<i64>,
    creative: bool,
    /// Load in safe mode: the server selects the packs itself, in its own copy of the files.
    safe_mode: bool,
    create: Option<Vec<u8>>,
    owner: String,
    player: String,
    properties: Vec<(String, String, Option<String>)>,
    state: State,
    resources: std::path::PathBuf,
    additional: Additional,
}
/// The launch's options the server follows.
#[derive(serde::Serialize, serde::Deserialize)]
struct Additional {
    pregen: bool,
    time: Option<i64>,
    weather: Option<String>,
    dimension: Option<String>,
    test_terrain: bool,
}

fn said(jobs: &mut Jobs, message: &impl serde::Serialize) {
    jobs.push(|to| {
        to.push(SAID);
        if let Err(e) = serde_json::to_writer(to, message) {
            log::error!("Horizon: a message of the world's server: {e}");
        }
    });
}

/// The window's end of its server in a worker.
pub(in crate::game) struct Elsewhere {
    asks: Sender<Ask>,
    options: Arc<Mutex<Option<ServerOptions>>>,
}
impl Elsewhere {
    pub(in crate::game) fn ask(&self, ask: Ask) {
        let _ = self.asks.send(ask);
        horizon_os::fibers::wake();
    }
    /// The server's options as it last told them.
    pub(in crate::game) fn options(&self) -> Option<ServerOptions> {
        *horizon_os::sync::lock(&self.options).ok()?
    }
}

/// Starts the worker on `launch`'s world, and the thread that carries its messages, which ends
/// with the server.
pub(super) fn start(
    launch: &Launch,
    safe_mode: bool,
    options: &Options,
    flags: Arc<Flags>,
    ready: Sender<Ready>,
) -> Result<(JoinHandle<()>, Elsewhere)> {
    let state = State::of(&flags);
    let setup = Setup {
        folder: launch.folder.clone(),
        name: launch.name.clone(),
        seed: launch.seed,
        creative: launch.creative,
        safe_mode,
        create: launch
            .create
            .as_ref()
            .map(WorldOptions::to_bytes)
            .transpose()?,
        owner: format!("{:032x}", launch.owner),
        player: launch.player.clone(),
        properties: Vec::new(),
        state: state.clone(),
        resources: options.resources.clone(),
        additional: Additional {
            pregen: options.pregen || horizon_hooks::engine::pregen_command(),
            time: options.time,
            weather: options.weather.clone(),
            dimension: options.dimension.clone(),
            test_terrain: options.test_terrain,
        },
    };
    let dir = horizon_os::env::current_dir()?;
    let saves = format!("{}/", dir.join("saves").to_string_lossy());
    let world = format!("{saves}{}/", launch.folder);
    // The player's own files, this world's among them; other worlds stay here.
    let files: Vec<_> = horizon_os::fs::files_under(&dir)
        .into_iter()
        .filter(|(path, _)| !path.starts_with(&saves) || path.starts_with(&world))
        .collect();
    let helper = Helper::start_program(
        INTEGRATED_SERVER_THREAD,
        &serde_json::to_vec(&setup)?,
        &files,
        &["", &world],
        NOT_HELD,
    )?;
    drop(files);
    let (asks, asked) = channel();
    let options = Arc::new(Mutex::new(None));
    let told_options = options.clone();
    let thread = horizon_os::thread::Builder::new()
        .name(BRIDGE.into())
        .spawn(move || {
            let _finished = Finished(flags.clone());
            let mut bridge = Bridge {
                helper,
                flags,
                ready,
                pipe: None,
                sent: state,
                options: told_options,
            };
            if let Err(why) = bridge.run(&asked) {
                log::error!("Horizon: integrated server: {why}");
                *horizon_os::sync::lock(&bridge.flags.failure).unwrap() = Some(why.to_string());
                let _ = bridge.ready.send(Err(why));
            }
        })?;
    Ok((thread, Elsewhere { asks, options }))
}

/// The page's side.
struct Bridge {
    helper: Helper,
    flags: Arc<Flags>,
    ready: Sender<Ready>,
    pipe: Option<Pipe>,
    sent: State,
    options: Arc<Mutex<Option<ServerOptions>>>,
}
impl Bridge {
    /// Carries messages until the server ends; an error says why it failed.
    fn run(&mut self, asked: &Receiver<Ask>) -> std::result::Result<(), OpenFailure> {
        let mut jobs = Jobs::default();
        let (mut stopping, mut canceled) = (false, false);
        let mut fixed = [0; 2];
        loop {
            while let Some(event) = self.helper.take() {
                let message = match event {
                    Event::Ready(_) => continue,
                    Event::Failed(why) => return Err(OpenFailure::Other(why)),
                    Event::Answer(message) => message,
                };
                match message.split_first() {
                    Some((&NET, bytes)) => {
                        if let Some(pipe) = &mut self.pipe
                            && pipe.write_all(bytes).is_err()
                        {
                            // The window left; the server is told by its own end closing.
                            self.pipe = None;
                        }
                    }
                    Some((&SAID, bytes)) => {
                        match serde_json::from_slice(bytes)
                            .map_err(|e| OpenFailure::Other(e.to_string()))?
                        {
                            Told::Ready(name) => {
                                let (ours, theirs) = Pipe::pair();
                                self.pipe = Some(carried(ours));
                                let _ = self.ready.send(Ok((theirs, name)));
                            }
                            Told::Status(status) => self.take_status(*status, &mut fixed),
                            Told::Shared(news) => {
                                horizon_os::net::tell_shared_world_news(news);
                            }
                            Told::Finished(None) => return Ok(()),
                            Told::Finished(Some(why)) => return Err(why),
                        }
                    }
                    _ => {}
                }
            }
            jobs.clear();
            while let Ok(ask) = asked.try_recv() {
                said(&mut jobs, &ask);
            }
            let state = State::of(&self.flags);
            if state != self.sent {
                said(&mut jobs, &Ask::State(state.clone()));
                self.sent = state;
            }
            if let Some(pipe) = &mut self.pipe
                && !carry(pipe, &mut jobs)
            {
                self.pipe = None;
            }
            if !canceled && self.flags.upgrade.is_canceled() {
                canceled = true;
                said(&mut jobs, &Ask::CancelUpgrade);
            }
            if !stopping && self.flags.stop.load(Ordering::Acquire) {
                stopping = true;
                said(&mut jobs, &Ask::Stop);
            }
            self.helper.send(&jobs);
            horizon_os::fibers::pause(LOOK);
        }
    }

    fn take_status(&self, status: Status, fixed: &mut [i32; 2]) {
        let flags = &self.flags;
        flags
            .smoothed_tick_ms
            .store(status.tick_ms, Ordering::Relaxed);
        flags.saving.store(status.saving, Ordering::Relaxed);
        flags.published.store(status.published, Ordering::Relaxed);
        if let Ok(mut options) = horizon_os::sync::lock(&self.options) {
            *options = status.options;
        }
        if let Ok(mut debug) = horizon_os::sync::lock(&flags.debug) {
            *debug = status.debug;
        }
        flags.load.set(status.load);
        if status.fixing {
            flags.upgrade.set_file_fixing();
        }
        let [done, all] = status.fixed;
        flags.upgrade.add_total_file_fix_operations(all - fixed[1]);
        flags
            .upgrade
            .increment_finished_operations_by(done - fixed[0]);
        *fixed = status.fixed;
    }
}

/// This end of a connection, read without waiting, with its thread woken when bytes come.
fn carried(mut pipe: Pipe) -> Pipe {
    pipe.set_nonblocking(true);
    pipe.on_ready(horizon_os::fibers::wake);
    pipe
}

/// Adds what came through the pipe to `jobs`; false once it closed.
fn carry(pipe: &mut Pipe, jobs: &mut Jobs) -> bool {
    let mut bytes = Vec::new();
    let mut part = [0; 16 << 10];
    let open = loop {
        match pipe.read(&mut part) {
            Ok(0) => break false,
            Ok(n) => bytes.extend_from_slice(&part[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break true,
            Err(_) => break false,
        }
        if bytes.len() >= MOST {
            // More waits: looked at again at once.
            horizon_os::fibers::wake();
            break true;
        }
    };
    if !bytes.is_empty() {
        jobs.push(|to| {
            to.push(NET);
            to.extend_from_slice(&bytes);
        });
    }
    open
}

/// The setup of the program this worker runs.
static SETUP: Mutex<Option<Setup>> = Mutex::new(None);
static TOLD_END: AtomicBool = AtomicBool::new(false);

fn tell(message: &Told) {
    let mut bytes = vec![SAID];
    match serde_json::to_writer(&mut bytes, message) {
        Ok(()) => helpers::post(&bytes),
        Err(e) => log::error!("Horizon: a message of the world's server: {e}"),
    }
}
fn tell_end(failure: Option<OpenFailure>) {
    if !TOLD_END.swap(true, Ordering::Relaxed) {
        // The page has every file before it hears that the world is closed.
        helpers::save_files();
        tell(&Told::Finished(failure));
    }
}

/// What the worker runs (`horizon_os::helpers::on_program`): the game's own `start`, which comes
/// to [`run`] once its resources are loaded.
pub fn program(setup: &[u8], start: impl FnOnce()) {
    match serde_json::from_slice(setup) {
        Ok(setup) => {
            *SETUP.lock().unwrap_or_else(|e| e.into_inner()) = Some(setup);
            start();
            tell_end(Some(OpenFailure::Other(
                "the world's server did not start".into(),
            )));
        }
        Err(e) => tell_end(Some(OpenFailure::Other(e.to_string()))),
    }
}

/// The options of this worker's game: the integrated server's, whatever the page's were.
pub(in crate::game) fn take_options(options: &mut Options) {
    options.execution_role = ExecutionRole::IntegratedServer;
    options.dedicated = Some(Vec::new());
    options.headless = true;
    options.offscreen = true;
    let setup = SETUP.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(setup) = &*setup {
        options.resources = setup.resources.clone();
        options.player_name = Some(setup.player.clone());
        let Additional {
            pregen,
            time,
            weather,
            dimension,
            test_terrain,
        } = &setup.additional;
        options.pregen = *pregen;
        options.time = *time;
        options.weather = weather.clone();
        options.dimension = dimension.clone();
        options.test_terrain = *test_terrain;
        horizon_client::command::vanilla::set_horizon_commands(*pregen);
    }
}

/// Runs the world the page asked for on a green thread of its own, and carries its messages.
pub(in crate::game) fn run(
    res: Arc<Resources>,
    pack: PackResources,
    options: Options,
    settings: Settings,
) -> Result<()> {
    match serve_page(res, pack, options, settings) {
        Ok(()) => {
            tell_end(None);
            Ok(())
        }
        Err(e) => {
            let (why, failure) = (e.to_string(), OpenFailure::classify(e));
            tell_end(Some(failure));
            Err(why.into())
        }
    }
}

fn serve_page(
    res: Arc<Resources>,
    pack: PackResources,
    options: Options,
    settings: Settings,
) -> Result<()> {
    let setup = horizon_os::sync::lock(&SETUP)
        .unwrap_or_else(|e| e.into_inner())
        .take()
        .ok_or("the page named no world")?;
    let rule_registry = Arc::new(crate::game::api_values::game_rule_registry());
    let create = setup
        .create
        .map(|bytes| WorldOptions::from_bytes(&bytes, rule_registry.clone()))
        .transpose()?;
    let safe_mode = if setup.safe_mode {
        let world = horizon_os::env::current_dir()?
            .join("saves")
            .join(&setup.folder);
        Some(SafeRetry::begin(&world, &options.resources)?)
    } else {
        None
    };
    let launch = Launch {
        safe_mode,
        folder: setup.folder,
        rule_registry,
        name: setup.name,
        seed: setup.seed,
        creative: setup.creative,
        create,
        owner: u128::from_str_radix(&setup.owner, 16)?,
        player: setup.player,
        owner_profile: (!setup.properties.is_empty()).then(|| {
            let properties = setup.properties;
            Arc::new(OwnerProfile::new(move || {
                properties
                    .iter()
                    .cloned()
                    .map(|(name, value, signature)| Property {
                        name,
                        value,
                        signature,
                    })
                    .collect()
            }))
        }),
    };
    let flags = Arc::new(Flags::default());
    setup.state.set(&flags);
    let (ready_tx, ready) = channel::<Ready>();
    let (tasks, server_tasks) = channel::<Task>();
    let server_flags = flags.clone();
    let thread = horizon_os::thread::Builder::new()
        .name(INTEGRATED_SERVER_THREAD.into())
        .stack_size(server_thread_stack())
        .spawn(move || {
            let _finished = Finished(server_flags.clone());
            let result = serve(
                &res,
                pack,
                options,
                settings,
                launch,
                false,
                server_flags.clone(),
                server_tasks,
                &ready_tx,
            );
            result.map_err(OpenFailure::classify)
        })?;
    carry_until_end(&flags, &tasks, &ready, &thread);
    // The thread has ended.
    thread
        .join()
        .unwrap_or_else(|_| Err(OpenFailure::Other("the server panicked".into())))
        .map_err(Into::into)
}

/// The worker's side, until the server's thread ends.
fn carry_until_end(
    flags: &Arc<Flags>,
    tasks: &Sender<Task>,
    ready: &Receiver<Ready>,
    server: &JoinHandle<std::result::Result<(), OpenFailure>>,
) {
    let mut pipe: Option<Pipe> = None;
    let options = Arc::new(Mutex::new(None));
    let (mut told, mut told_at, mut asked_at) = (Status::default(), None, None::<Instant>);
    let mut early = Vec::new();
    loop {
        let ended = server.is_finished();
        while let Some(message) = helpers::received() {
            match message.split_first() {
                Some((&NET, bytes)) => match &mut pipe {
                    Some(to) => {
                        let _ = to.write_all(bytes);
                    }
                    None => early.extend_from_slice(bytes),
                },
                Some((&SAID, bytes)) => match serde_json::from_slice(bytes) {
                    Ok(ask) => take_ask(ask, flags, tasks),
                    Err(e) => log::error!("Horizon: the page's message: {e}"),
                },
                _ => {}
            }
        }
        if let Ok(Ok((theirs, name))) = ready.try_recv() {
            tell(&Told::Ready(name));
            let mut theirs = carried(theirs);
            let _ = theirs.write_all(&std::mem::take(&mut early));
            pipe = Some(theirs);
        }
        if let Some(from) = &mut pipe {
            let mut bytes = vec![NET];
            let open = read_all(from, &mut bytes);
            if bytes.len() > 1 {
                helpers::post(&bytes);
            }
            if !open {
                pipe = None;
            }
        }
        if let Some(news) = horizon_os::net::shared_world_news() {
            tell(&Told::Shared(news));
        }
        let now = Instant::now();
        // The server's thread reads its options between two ticks, for the World Options screen.
        if pipe.is_some() && asked_at.is_none_or(|at| now - at >= OPTIONS_EVERY) {
            asked_at = Some(now);
            let options = options.clone();
            let _ = tasks.send(Box::new(move |g| {
                *options.lock().unwrap_or_else(|e| e.into_inner()) = Some(g.server_options());
            }));
        }
        if told_at.is_none_or(|at| now - at >= STATUS_EVERY) {
            told_at = Some(now);
            let status = Status::of(flags, &options);
            if status != told {
                tell(&Told::Status(Box::new(status.clone())));
                told = status;
            }
        }
        if ended {
            return;
        }
        horizon_os::fibers::pause(LOOK);
    }
}

fn read_all(pipe: &mut Pipe, bytes: &mut Vec<u8>) -> bool {
    let mut part = [0; 16 << 10];
    loop {
        match pipe.read(&mut part) {
            Ok(0) => return false,
            Ok(n) => bytes.extend_from_slice(&part[..n]),
            Err(e) => return e.kind() == std::io::ErrorKind::WouldBlock,
        }
    }
}

fn take_ask(ask: Ask, flags: &Flags, tasks: &Sender<Task>) {
    match ask {
        Ask::State(state) => state.set(flags),
        Ask::Stop => flags.request_stop(),
        Ask::CancelUpgrade => flags.upgrade.set_canceled(),
        Ask::Pregen(enabled) => queue_pregen(tasks, enabled),
        Ask::WorldOptions(before, wanted) => {
            let _ = tasks.send(Box::new(move |g| g.apply_world_options(&before, &wanted)));
        }
    }
}

impl Status {
    fn of(flags: &Flags, options: &Mutex<Option<ServerOptions>>) -> Self {
        let fixed = flags.upgrade.total_file_fix_stats();
        Self {
            tick_ms: flags.smoothed_tick_ms.load(Ordering::Relaxed),
            saving: flags.saving.load(Ordering::Relaxed),
            published: flags.published.load(Ordering::Relaxed),
            options: *options.lock().unwrap_or_else(|e| e.into_inner()),
            debug: horizon_os::sync::lock(&flags.debug)
                .map(|debug| debug.clone())
                .unwrap_or_default(),
            load: ServerLoadView::get(&flags.load),
            fixing: flags.upgrade.is_file_fixing(),
            fixed: [fixed.finished_operations(), fixed.total_operations()],
        }
    }
}
