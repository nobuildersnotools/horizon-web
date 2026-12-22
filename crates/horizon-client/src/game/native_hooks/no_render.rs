use super::*;

/// What a mod leaves out of the world drawn (`native_no_render`), on this
/// client only: hidden entities are still there to pick up and collide with.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct NativeNoRender {
    /// Dropped items (and items being picked up) aren't drawn.
    pub(crate) items_hidden: bool,
    /// Dropped items lie still: no bob or spin (`ItemEntityRenderer` at age 0).
    pub(crate) items_still: bool,
    /// A dropped stack is drawn as one item, not a pile of up to five.
    pub(crate) one_copy: bool,
    /// Experience orbs aren't drawn.
    pub(crate) orbs: bool,
    /// Falling blocks aren't drawn.
    pub(crate) falling_blocks: bool,
    /// Firework rockets aren't drawn (their sparks: `particles.fireworks`).
    pub(crate) fireworks: bool,
    /// Particles never made.
    pub(crate) particles: horizon_client::particles::ParticleHide,
}

thread_local! {
    static NOW: std::cell::Cell<NativeNoRender> = std::cell::Cell::default();
}

/// What this frame leaves undrawn, as `native_no_render` answered at its start.
pub(in crate::game) fn no_render_now() -> NativeNoRender {
    NOW.get()
}
/// `all`, or none of it while a mod hides it.
pub(in crate::game) fn unless<T>(hidden: bool, all: &[T]) -> &[T] {
    if hidden { &[] } else { all }
}

impl Game<'_> {
    /// Asks what the mods hide, for this frame.
    pub(in crate::game) fn ask_no_render(&self) -> NativeNoRender {
        let mut hide = NativeNoRender::default();
        self.native_no_render(&mut hide);
        NOW.set(hide);
        hide
    }
    /// What the world leaves undrawn this frame (`NativeNoRender`): dropped
    /// items hidden or still, orbs, falling blocks, rockets and particles.
    /// Asked once a frame while a world is drawn; particles follow from the
    /// next one made. Client-side.
    pub(in crate::game) fn native_no_render(&self, hide: &mut NativeNoRender) {
        let _ = hide;
    }
}
