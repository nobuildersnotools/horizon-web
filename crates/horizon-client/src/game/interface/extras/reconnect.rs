//! Auto-reconnect (`autoReconnect`, docs/extras.md) runs on the engine's connection hooks
//! (`horizon_client::reconnect::HOOKS`, registered in `interface/player_hooks.rs`). Its setting still lives
//! in the engine's extras, so it is handed over here; it leaves with the extras page (plan M5).
use crate::game::Game;
use horizon_client::{
    multiplayer::{Asked, Rejoin, Screen},
    reconnect::HOOKS,
    title::Mode,
};

impl Game<'_> {
    /// Once per frame: the `autoReconnect` setting, for the hook to read when a connection ends.
    pub(in crate::game) fn sync_reconnect_setting(&self) {
        HOOKS.set_enabled(self.settings.extras.auto_reconnect);
    }
    /// The Disconnected screen's Reconnect and Auto Reconnect buttons.
    pub(in crate::game) fn rejoin_buttons(&self) -> Rejoin {
        Rejoin {
            offered: HOOKS.offered(),
            auto: self.settings.extras.auto_reconnect,
            ..Default::default()
        }
    }
    /// What the player clicked of them.
    pub(in crate::game) fn rejoin_clicks(&mut self) {
        let Some(asked) = self.title.as_mut().and_then(|t| match &mut t.mode {
            Mode::Multiplayer(screen) => screen.take_asked(),
            _ => None,
        }) else {
            return;
        };
        let planned = match asked {
            Asked::Reconnect => HOOKS.now(),
            Asked::ToggleAuto => {
                let on = !self.settings.extras.auto_reconnect;
                self.settings.extras.auto_reconnect = on;
                self.settings.save(&Self::options_path());
                HOOKS.toggled(on)
            }
        };
        let auto = self.settings.extras.auto_reconnect;
        if let Some(title) = self.title.as_mut()
            && let Mode::Multiplayer(Screen::Disconnected { retry, rejoin, .. }) = &mut title.mode
        {
            rejoin.auto = auto;
            *retry = planned;
        }
    }
}
