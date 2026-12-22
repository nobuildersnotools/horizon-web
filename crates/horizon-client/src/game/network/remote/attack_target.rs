use super::*;

impl Game<'_> {
    /// Send one selected attack with the same prediction and charge bookkeeping as vanilla.
    pub(in crate::game) fn remote_attack_entity(&mut self, id: i32, distance: f64) -> bool {
        if self.tnts.iter().any(|tnt| tnt.id as i32 == id) && !self.held_range_allows(distance) {
            return false;
        }
        if let Some(index) = self.mobs.iter().position(|mob| mob.id as i32 == id) {
            if !self.held_range_allows(distance) {
                return false;
            }
            self.native_attack_reach(distance);
            let kind = format!(
                "minecraft:{}",
                self.mobs[index].kind.id.trim_start_matches("minecraft:")
            );
            let (mob_id, at) = (self.mobs[index].id, self.mobs[index].position);
            self.native_player_attacked(mob_id, &kind, [at.x, at.y, at.z]);
            self.send(S::Attack(play::Attack { id }));
            self.remote_sweep_event(&kind, true);
            self.pvp_attacked(id, distance);
            self.remote_player_attack(index);
        } else {
            self.send(S::Attack(play::Attack { id }));
            self.native_object_attacked(id as u32);
            if let Some(projectile) = self
                .creatures
                .projectiles
                .iter()
                .find(|p| p.id as i32 == id)
            {
                if !self.redirectable_projectile(projectile) {
                    self.remote_sweep_event("minecraft:shulker_bullet", false);
                    self.remote_attacker_extra_knockback();
                }
            } else if let Some((kind, living)) = self.remote_attacked_object(id) {
                self.remote_sweep_event(&kind, living);
                // Boats, minecarts and End crystals override `Entity.hurtClient` to return true,
                // so a sprint hit runs the attacker's side of `causeExtraKnockback`.
                if !living && kind != "minecraft:tnt" {
                    self.remote_attacker_extra_knockback();
                }
            }
        }
        self.reset_attack_strength();
        true
    }
}
