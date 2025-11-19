use frontide_core::SimVec2;
use frontide_orders::{CommandOrderKey, CommandPayload};
use serde::{Deserialize, Serialize};

use crate::data::TowerKind;

pub(crate) const ACTION_BUILD: u16 = 0x0100;
pub(crate) const ACTION_UPGRADE: u16 = 0x0101;
pub(crate) const ACTION_SELL: u16 = 0x0102;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub(crate) struct GridPoint {
    pub x: i32,
    pub y: i32,
}

impl GridPoint {
    pub(crate) fn from_sim(vec: SimVec2) -> Self {
        Self {
            x: vec.x.to_num::<i32>(),
            y: vec.y.to_num::<i32>(),
        }
    }

    pub(crate) fn to_sim(self) -> SimVec2 {
        SimVec2::from_i32(self.x, self.y)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum TowerDefenseCommand {
    Build { tile: GridPoint, kind: TowerKind },
    Upgrade { tile: GridPoint },
    Sell { tile: GridPoint },
}

impl CommandPayload for TowerDefenseCommand {
    fn action_id(&self) -> u16 {
        match self {
            TowerDefenseCommand::Build { .. } => ACTION_BUILD,
            TowerDefenseCommand::Upgrade { .. } => ACTION_UPGRADE,
            TowerDefenseCommand::Sell { .. } => ACTION_SELL,
        }
    }

    fn order_key(&self) -> CommandOrderKey {
        match self {
            TowerDefenseCommand::Build { tile, kind } => {
                CommandOrderKey::new(tile.x as i64, tile.y as i64, kind.order_rank())
            }
            TowerDefenseCommand::Upgrade { tile } => {
                CommandOrderKey::new(tile.x as i64, tile.y as i64, 0)
            }
            TowerDefenseCommand::Sell { tile } => {
                CommandOrderKey::new(tile.x as i64, tile.y as i64, 0)
            }
        }
    }
}
