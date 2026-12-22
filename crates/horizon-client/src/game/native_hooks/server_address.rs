#![allow(
    dead_code,
    reason = "a fork hook point: native mods' mixins call it, nothing in the game does"
)]
use super::*;

impl Game<'_> {
    /// The server played on, as its address was given; None in single player.
    pub(in crate::game) fn native_server_address(&self) -> Option<String> {
        self.remote.as_ref()?;
        self.last_server.address().map(str::to_owned)
    }
}
