#![allow(
    dead_code,
    reason = "a fork hook point: native mods' mixins call it, nothing in the game does"
)]
use super::*;

impl Game<'_> {
    /// The Eaglercraft server's own pause menu (its `pause_menu.yml`: a
    /// server info button, a Discord button and icons), while on the server
    /// that sent it; None elsewhere or when it sent none.
    pub(in crate::game) fn native_eagler_pause_menu(
        &self,
    ) -> Option<std::sync::Arc<horizon_protocol::eagler::PauseMenu>> {
        self.remote.as_ref()?;
        let address = self.last_server.address()?.to_ascii_lowercase();
        if !address.starts_with("ws://") && !address.starts_with("wss://") {
            return None;
        }
        horizon_protocol::eagler::pause_menu()
    }
}
