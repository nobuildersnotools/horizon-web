//! The browser has no SDL: its Gamepad API already gives every pad it knows the standard
//! layout, so no pad is read or rumbled through SDL there.
use horizon_client::gamepad::{PadState, Seen};

pub(super) fn is_steam_physical(_vendor: Option<u16>, _product: Option<u16>) -> bool {
    false
}
pub(super) fn is_switch_2(_vendor: Option<u16>, _product: Option<u16>) -> bool {
    false
}
pub(super) fn with_extras(common: PadState, _sdl: PadState) -> PadState {
    common
}
pub(super) fn pump(_gilrs: Option<&gilrs::Gilrs>) {}
pub(super) fn forget(_id: gilrs::GamepadId) {}
pub(super) fn connected(_id: gilrs::GamepadId, _pad: &gilrs::Gamepad) {}
pub(super) fn mapped(_id: gilrs::GamepadId) -> bool {
    false
}
pub(super) fn replay(
    _id: gilrs::GamepadId,
    _seen: &mut Seen,
    _peaks: &mut [[f32; 2]; 2],
    _common: Option<PadState>,
) {
}
pub(super) fn state_for(
    _gilrs: &gilrs::Gilrs,
    _id: gilrs::GamepadId,
    _vendor: Option<u16>,
    _product: Option<u16>,
) -> Option<PadState> {
    None
}
pub(super) fn state_any(
    _seen: &mut Seen,
    _peaks: &mut [[f32; 2]; 2],
) -> Option<(PadState, String, u16, u16)> {
    None
}

pub(super) mod rumble {
    use super::super::{Grips, PadId};
    use horizon_client::gamepad::Pulse;

    pub(crate) fn supported(_vendor: Option<u16>, _product: Option<u16>) -> bool {
        false
    }

    #[derive(Default)]
    pub(crate) struct Motor;

    impl Motor {
        pub(in super::super) fn play_mapped(
            &mut self,
            _grips: &mut Grips,
            _gilrs: &mut gilrs::Gilrs,
            _id: PadId,
            _pulse: Pulse,
        ) -> bool {
            false
        }
        pub(crate) fn follow(&mut self, _active: Option<gilrs::GamepadId>, _solo: bool) {}
        pub(crate) fn stop(&mut self) {}
        pub(crate) fn play(
            &mut self,
            _source: Option<(&gilrs::Gilrs, gilrs::GamepadId)>,
            _pulse: Pulse,
        ) -> bool {
            false
        }
    }
}
