use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use bevy::prelude::World;
use frontide_core::{num::SimNum, SimIdComponent, SimVec2};
use frontide_net_server::{
    runtime::{AuthoritySessionConfig, FogFilter},
    SealedFrame,
};
use frontide_orders::PlayerId;

use crate::components::{Creep, Position, Tower};
use crate::net_snapshot;

const DETECTION_RADIUS: f32 = 12.0;

#[derive(Debug)]
pub struct TowerVisibilityState {
    entity_masks: HashMap<u64, u64>,
    full_mask: u64,
    detection_sq: SimNum,
}

impl Default for TowerVisibilityState {
    fn default() -> Self {
        let radius = SimNum::from_num(DETECTION_RADIUS);
        Self {
            entity_masks: HashMap::new(),
            full_mask: u64::MAX,
            detection_sq: radius * radius,
        }
    }
}

impl TowerVisibilityState {
    pub fn new() -> Self {
        Self::default()
    }

    fn bit_for_player(player: PlayerId) -> u64 {
        let idx = u64::from(player);
        if idx >= u64::BITS as u64 {
            u64::MAX
        } else {
            1u64 << idx
        }
    }

    pub fn set_sessions(&mut self, sessions: &[AuthoritySessionConfig]) {
        self.full_mask = sessions.iter().fold(0u64, |mask, session| {
            mask | Self::bit_for_player(session.player_id)
        });
        if self.full_mask == 0 {
            self.full_mask = u64::MAX;
        }
    }

    pub fn rebuild(&mut self, world: &mut World) {
        self.entity_masks.clear();
        let mut tower_positions: Vec<(PlayerId, SimVec2)> = Vec::new();
        {
            let mut tower_query = world.query::<(&SimIdComponent, &Position, &Tower)>();
            for (sim_id, position, tower) in tower_query.iter(world) {
                let mask = Self::bit_for_player(tower.owner);
                self.entity_masks.insert(sim_id.0 .0, mask);
                tower_positions.push((tower.owner, position.0));
            }
        }

        let mut creep_query = world.query::<(&SimIdComponent, &Position, &Creep)>();
        for (sim_id, position, _) in creep_query.iter(world) {
            let mut mask = 0u64;
            for (owner, tower_pos) in &tower_positions {
                if position.0.distance_squared(*tower_pos) <= self.detection_sq {
                    mask |= Self::bit_for_player(*owner);
                }
            }
            if mask != 0 {
                self.entity_masks.insert(sim_id.0 .0, mask);
            }
        }
    }

    pub fn visible_for(&self, entity: u64, player_mask: u64) -> bool {
        let mask = self
            .entity_masks
            .get(&entity)
            .copied()
            .unwrap_or(self.full_mask);
        mask & player_mask != 0
    }
}

pub struct TowerDefenseFogFilter {
    visibility: Arc<Mutex<TowerVisibilityState>>,
    session_masks: HashMap<u32, u64>,
    chunk_size: usize,
}

impl TowerDefenseFogFilter {
    pub fn new(
        visibility: Arc<Mutex<TowerVisibilityState>>,
        sessions: &[AuthoritySessionConfig],
        chunk_size: usize,
    ) -> Self {
        let mut session_masks = HashMap::new();
        if let Ok(mut state) = visibility.lock() {
            state.set_sessions(sessions);
            for session in sessions {
                let mask = TowerVisibilityState::bit_for_player(session.player_id);
                session_masks.insert(session.session_id, mask);
            }
        }
        Self {
            visibility,
            session_masks,
            chunk_size: chunk_size.max(1),
        }
    }
}

impl std::fmt::Debug for TowerDefenseFogFilter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TowerDefenseFogFilter")
            .field("chunk_size", &self.chunk_size)
            .finish()
    }
}

impl FogFilter for TowerDefenseFogFilter {
    fn filter_frame(&mut self, _session_id: u32, _frame: &mut SealedFrame) {}

    fn filter_snapshot(&mut self, session_id: u32, base_tick: u32, chunks: &mut Vec<Vec<u8>>) {
        let Some(player_mask) = self.session_masks.get(&session_id).copied() else {
            return;
        };
        if player_mask == 0 {
            return;
        }

        let mut payload = Vec::new();
        for chunk in chunks.iter() {
            payload.extend_from_slice(chunk);
        }
        if payload.is_empty() {
            return;
        }

        let Some(mut frame) = net_snapshot::decode_frame(&payload, base_tick) else {
            return;
        };

        if let Ok(state) = self.visibility.lock() {
            frame
                .units
                .retain(|net_id, _| state.visible_for(net_id.0, player_mask));
        } else {
            return;
        }

        let filtered = net_snapshot::encode_frame(&frame);
        chunks.clear();
        if filtered.is_empty() {
            chunks.push(Vec::new());
        } else {
            for slice in filtered.chunks(self.chunk_size) {
                chunks.push(slice.to_vec());
            }
        }
    }
}
