//! Horizon: native Rust client for Minecraft Java Edition 26.3 gameplay.
#![forbid(unsafe_code)]

/// Identifies this executable as the game for launcher imports. `main` reads it so the
/// linker keeps it; it carries neither an API version nor a per-build id.
static GAME_IDENTITY: [u8; horizon_mod_package::game_identity::MARK.len()] =
    horizon_mod_package::game_identity::MARK;

fn main() {
    // The page starts the game once it has installed the game's files.
    #[cfg(target_arch = "wasm32")]
    {
        horizon_os::web::on_start(start);
        // A page that can't share its memory meshes in workers that run this same module.
        horizon_os::helpers::on_start(horizon_client::streaming::mesh_helpers::start);
        // And runs single player's server in one.
        horizon_os::helpers::on_program(|_, setup| {
            horizon_client::entry::world_server(&setup, start);
        });
    }
    #[cfg(not(target_arch = "wasm32"))]
    start();
}

fn start() {
    horizon_guest_stack::run_main(|| {
        std::hint::black_box(&GAME_IDENTITY);
        horizon_game::main();
    });
}
