// game-module-cfg: target_arch = "wasm32"
//! Shared worlds in the browser build: Open to LAN shares the world through
//! a relay (horizon-os net.rs), whose join code comes a moment later. The
//! window tells the player the code, or why sharing failed.
use super::Game;
use horizon_client::text::Text;

impl Game<'_> {
    /// Adds the resource pack the player picked (Open Pack Folder).
    pub(super) fn poll_picked_pack(&mut self) -> horizon_client::Result<()> {
        if let Some(file) = super::packs::take_picked_pack() {
            self.handle_option_events(vec![horizon_client::options_ui::Event::ImportPacks(vec![
                file,
            ])])?;
        }
        Ok(())
    }

    /// The relay's answer to Open to LAN, in the chat.
    pub(super) fn poll_shared_world(&mut self) {
        let Some(news) = horizon_os::net::shared_world_news() else {
            return;
        };
        let message = match news {
            Ok(code) => Text::literal("Shared world opened. Join code: ")
                .append(Text::copyable(code))
                .append(" (other players type it in Join Shared World, on the title screen)"),
            Err(reason) => Text::literal(format!("Could not share the world: {reason}"))
                .with_color(horizon_client::text::RED),
        };
        self.system_message(message);
    }
}
