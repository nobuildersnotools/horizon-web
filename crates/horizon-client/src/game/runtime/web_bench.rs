//! The page's benchmark (`?bench`, or `horizon.horizon_bench()` in its console), for a world
//! on any server: only the view moves, by the camera `horizon-ctl`'s `camera pose` uses, and
//! nothing is asked of the server. `horizon-client --benchmark` makes a world of its own, which
//! a page opened from the disk can't.
//!
//! Once the world has loaded it turns once around at the player's eyes and once high above
//! them, with frames as fast as they are drawn, then meshes every section again at the
//! display's rate.
#![cfg(target_arch = "wasm32")]

use super::Game;
use super::control::ControlCamera;
use horizon_core::geometry::Vec3;
use horizon_os::time::{Duration, Instant};
use horizon_os::web;
use serde_json::{Value, json};
use std::cell::RefCell;

/// How long a turn is, after a moment for the pace to settle.
const TURN: Duration = Duration::from_secs(12);
const SETTLE: Duration = Duration::from_secs(1);
/// A server keeps sending single changes, so loaded is nearly nothing left, for so many frames.
const LEFT: usize = 4;
const QUIET: u32 = 30;
/// Loading or meshing that hasn't ended by then is measured as it is.
const PATIENCE: Duration = Duration::from_secs(90);

/// A turn's name, how high above the eyes it is, and its pitch.
const TURNS: [(&str, f64, f32); 2] = [("ground", 0.0, 5.0), ("above", 40.0, 35.0)];

enum Step {
    /// Until a world is there and has loaded.
    Load { since: Option<Instant>, quiet: u32 },
    Turn {
        index: usize,
        started: Instant,
        counting: bool,
    },
    /// `seen`: the sections waiting were counted; `ended`: when they first were done.
    Mesh {
        started: Instant,
        seen: bool,
        quiet: u32,
        ended: Option<Instant>,
    },
}

struct Bench {
    step: Step,
    mesh_only: bool,
    /// The frame it last looked at: it is asked more often than frames are drawn.
    frame: u64,
    eyes: [f64; 3],
    yaw: f32,
    /// The sections meshed before the last step.
    meshed: u64,
    result: serde_json::Map<String, Value>,
}

thread_local! {
    static BENCH: RefCell<Option<Bench>> = const { RefCell::new(None) };
}

/// Whether a benchmark measures now: no frame limit holds it back.
pub(super) fn measuring() -> bool {
    BENCH.with_borrow(|b| {
        b.as_ref()
            .is_some_and(|b| matches!(b.step, Step::Turn { .. }))
    })
}

impl Game<'_> {
    /// What still waits to be loaded, meshed or uploaded.
    fn bench_waiting(&self) -> usize {
        self.streaming
            .stages()
            .iter()
            .filter(|(stage, _)| *stage != "protos")
            .map(|(_, n)| n)
            .sum::<usize>()
            + self.pending_uploads.len()
            + self.remote_backlog()
    }

    /// Runs the benchmark the page asked for, if it did.
    pub(super) fn advance_web_bench(&mut self) {
        if let Some(mesh_only) = web::take_bench() {
            BENCH.with_borrow_mut(|b| {
                b.get_or_insert_with(|| Bench {
                    step: Step::Load {
                        since: None,
                        quiet: 0,
                    },
                    mesh_only,
                    frame: 0,
                    eyes: [0.0; 3],
                    yaw: 0.0,
                    meshed: 0,
                    result: serde_json::Map::new(),
                });
            });
            web::bench_said("join a server to start", false);
        }
        let Some(mut bench) = BENCH.take() else {
            return;
        };
        let frame = self.frames;
        if bench.frame == frame {
            BENCH.set(Some(bench));
            return;
        }
        bench.frame = frame;
        if self.step_web_bench(&mut bench) {
            BENCH.set(Some(bench));
        } else {
            self.control_camera = None;
        }
    }

    /// One frame of the benchmark; false when it is over.
    fn step_web_bench(&mut self, bench: &mut Bench) -> bool {
        let now = Instant::now();
        let eyes = self.eye_position().filter(|_| self.title.is_none());
        let Some(eyes) = eyes else {
            // Left the world, or not in one yet.
            if !matches!(bench.step, Step::Load { .. }) {
                web::bench_said("stopped: the world was left", false);
                return false;
            }
            return true;
        };
        let waiting = self.bench_waiting();
        match &mut bench.step {
            Step::Load { since, quiet } => {
                if since.is_none() {
                    web::bench_said("waiting for the world to load…", false);
                }
                let since = *since.get_or_insert(now);
                *quiet = if waiting <= LEFT && self.streaming.meshed_total > 0 {
                    *quiet + 1
                } else {
                    0
                };
                if *quiet >= QUIET || now - since > PATIENCE {
                    bench.eyes = eyes;
                    bench.yaw = self.yaw;
                    bench
                        .result
                        .insert("loaded".into(), (*quiet >= QUIET).into());
                    if bench.mesh_only {
                        self.start_mesh(bench, now);
                    } else {
                        self.start_turn(bench, 0, now);
                    }
                }
            }
            Step::Turn {
                index,
                started,
                counting,
            } => {
                let index = *index;
                let (name, up, pitch) = TURNS[index];
                let past = now - *started;
                if past >= SETTLE && !*counting {
                    *counting = true;
                    self.reset_frame_stats();
                }
                let turned = past.saturating_sub(SETTLE).as_secs_f64() / TURN.as_secs_f64();
                if turned >= 1.0 {
                    bench.result.insert(name.into(), self.summary_with_passes());
                    if index + 1 < TURNS.len() {
                        self.start_turn(bench, index + 1, now);
                        return true;
                    }
                    self.start_mesh(bench, now);
                    return true;
                }
                self.control_camera = Some(ControlCamera {
                    position: Vec3::new(bench.eyes[0], bench.eyes[1] + up, bench.eyes[2]),
                    yaw: bench.yaw + (turned * 360.0) as f32,
                    pitch,
                    roll: None,
                    fov: None,
                });
            }
            Step::Mesh {
                started,
                seen,
                quiet,
                ended,
            } => {
                *seen |= waiting > LEFT;
                if *seen && waiting <= LEFT {
                    ended.get_or_insert(now);
                    *quiet += 1;
                } else {
                    *ended = None;
                    *quiet = 0;
                }
                let late = now - *started > PATIENCE;
                if *quiet >= QUIET || late {
                    let mut summary = self.summary_with_passes();
                    summary["done"] = (!late).into();
                    summary["sections"] = (self.streaming.meshed_total - bench.meshed).into();
                    summary["mesh_seconds"] =
                        (ended.unwrap_or(now) - *started).as_secs_f64().into();
                    bench.result.insert("mesh".into(), summary);
                    let size = self
                        .window
                        .as_ref()
                        .map(|w| w.inner_size())
                        .map(|s| [s.width, s.height]);
                    bench.result.insert(
                        "setup".into(),
                        json!({
                            "size": size,
                            "render_distance": self.streaming.radius,
                            "chunks": self.world.chunks.len(),
                            "position": bench.eyes,
                        }),
                    );
                    let result = Value::Object(std::mem::take(&mut bench.result));
                    web::bench_said(&result.to_string(), true);
                    return false;
                }
            }
        }
        true
    }

    fn start_mesh(&mut self, bench: &mut Bench, now: Instant) {
        self.control_camera = None;
        web::bench_said("meshing the view again…", false);
        self.reset_frame_stats();
        bench.meshed = self.streaming.meshed_total;
        self.all_sections_changed();
        bench.step = Step::Mesh {
            started: now,
            seen: false,
            quiet: 0,
            ended: None,
        };
    }

    fn start_turn(&mut self, bench: &mut Bench, index: usize, now: Instant) {
        web::bench_said(
            &format!("measuring frames, {} of {}…", index + 1, TURNS.len()),
            false,
        );
        bench.step = Step::Turn {
            index,
            started: now,
            counting: false,
        };
    }
}
