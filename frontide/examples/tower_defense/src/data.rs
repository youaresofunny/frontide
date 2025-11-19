use bevy::prelude::*;
use frontide_combat::{DamageModel, DamageType, ProjectileKind, WeaponSpec};
use frontide_core::SimNum;
use serde::{Deserialize, Serialize};

use crate::constants::{
    PROJECTILE_ARROW_INDEX, PROJECTILE_CANNON_INDEX, PROJECTILE_FROST_INDEX, PROJECTILE_NOVA_INDEX,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum TowerKind {
    Arrow,
    Cannon,
    Frost,
}

#[derive(Clone)]
pub(crate) struct TowerLevelSpec {
    pub cost: i32,
    pub weapon: WeaponSpec,
    pub projectile_index: usize,
    pub sprite_color: Color,
    pub projectile_color: Color,
    pub label: &'static str,
}

impl TowerLevelSpec {
    pub(crate) fn new(
        cost: i32,
        weapon: WeaponSpec,
        projectile_index: usize,
        sprite_color: Color,
        projectile_color: Color,
        label: &'static str,
    ) -> Self {
        Self {
            cost,
            weapon,
            projectile_index,
            sprite_color,
            projectile_color,
            label,
        }
    }
}

#[derive(Clone)]
pub(crate) struct TowerBlueprint {
    pub name: &'static str,
    pub summary: &'static str,
    pub sell_refund_percent: u32,
    pub levels: Vec<TowerLevelSpec>,
}

impl TowerBlueprint {
    pub(crate) fn new(
        name: &'static str,
        summary: &'static str,
        sell_refund_percent: u32,
        levels: Vec<TowerLevelSpec>,
    ) -> Self {
        Self {
            name,
            summary,
            sell_refund_percent,
            levels,
        }
    }

    pub(crate) fn level(&self, index: usize) -> &TowerLevelSpec {
        &self.levels[index]
    }

    pub(crate) fn next_level(&self, index: usize) -> Option<&TowerLevelSpec> {
        self.levels.get(index + 1)
    }

    pub(crate) fn total_investment(&self, level: usize) -> i32 {
        self.levels
            .iter()
            .take(level + 1)
            .map(|spec| spec.cost)
            .sum()
    }
}

impl TowerKind {
    pub(crate) fn blueprint(self) -> TowerBlueprint {
        match self {
            TowerKind::Arrow => TowerBlueprint::new(
                "Arrow",
                "Fast cadence, precision shots.",
                70,
                vec![
                    TowerLevelSpec::new(
                        12,
                        WeaponSpec::new(
                            18,
                            SimNum::from_num(4.5),
                            ProjectileKind::Ballistic {
                                speed: SimNum::from_num(2.6),
                                arc: SimNum::from_num(0.0),
                            },
                            DamageModel::Direct {
                                amount: 4,
                                hit_chance: 100,
                                crit_chance: 10,
                                crit_bonus: 2,
                                damage_type: DamageType::Kinetic,
                                splash_radius: None,
                                pierce: 0,
                                status: None,
                            },
                        ),
                        PROJECTILE_ARROW_INDEX,
                        Color::srgb(0.25, 0.75, 1.0),
                        Color::srgba(1.0, 0.85, 0.35, 0.95),
                        "Mk I",
                    ),
                    TowerLevelSpec::new(
                        18,
                        WeaponSpec::new(
                            14,
                            SimNum::from_num(5.0),
                            ProjectileKind::Ballistic {
                                speed: SimNum::from_num(2.8),
                                arc: SimNum::from_num(0.0),
                            },
                            DamageModel::Direct {
                                amount: 6,
                                hit_chance: 100,
                                crit_chance: 15,
                                crit_bonus: 3,
                                damage_type: DamageType::Kinetic,
                                splash_radius: None,
                                pierce: 1,
                                status: None,
                            },
                        ),
                        PROJECTILE_ARROW_INDEX,
                        Color::srgb(0.3, 0.85, 1.0),
                        Color::srgba(1.0, 0.93, 0.45, 0.95),
                        "Mk II",
                    ),
                    TowerLevelSpec::new(
                        26,
                        WeaponSpec::new(
                            10,
                            SimNum::from_num(5.2),
                            ProjectileKind::Ballistic {
                                speed: SimNum::from_num(3.0),
                                arc: SimNum::from_num(0.0),
                            },
                            DamageModel::Direct {
                                amount: 8,
                                hit_chance: 100,
                                crit_chance: 20,
                                crit_bonus: 5,
                                damage_type: DamageType::Kinetic,
                                splash_radius: None,
                                pierce: 1,
                                status: None,
                            },
                        ),
                        PROJECTILE_ARROW_INDEX,
                        Color::srgb(0.35, 0.95, 1.0),
                        Color::srgba(1.0, 1.0, 0.55, 0.95),
                        "Mk III",
                    ),
                ],
            ),
            TowerKind::Cannon => TowerBlueprint::new(
                "Cannon",
                "Splash shells that punish clusters.",
                65,
                vec![
                    TowerLevelSpec::new(
                        24,
                        WeaponSpec::new(
                            36,
                            SimNum::from_num(5.5),
                            ProjectileKind::Ballistic {
                                speed: SimNum::from_num(1.8),
                                arc: SimNum::from_num(0.0),
                            },
                            DamageModel::Direct {
                                amount: 9,
                                hit_chance: 100,
                                crit_chance: 0,
                                crit_bonus: 0,
                                damage_type: DamageType::Kinetic,
                                splash_radius: Some(SimNum::from_num(1.2)),
                                pierce: 1,
                                status: None,
                            },
                        ),
                        PROJECTILE_CANNON_INDEX,
                        Color::srgb(0.85, 0.5, 0.2),
                        Color::srgba(1.0, 0.65, 0.2, 0.95),
                        "Barrage",
                    ),
                    TowerLevelSpec::new(
                        32,
                        WeaponSpec::new(
                            30,
                            SimNum::from_num(6.0),
                            ProjectileKind::Ballistic {
                                speed: SimNum::from_num(2.0),
                                arc: SimNum::from_num(0.0),
                            },
                            DamageModel::Direct {
                                amount: 13,
                                hit_chance: 100,
                                crit_chance: 5,
                                crit_bonus: 4,
                                damage_type: DamageType::Kinetic,
                                splash_radius: Some(SimNum::from_num(1.6)),
                                pierce: 2,
                                status: None,
                            },
                        ),
                        PROJECTILE_CANNON_INDEX,
                        Color::srgb(0.92, 0.6, 0.25),
                        Color::srgba(1.0, 0.75, 0.3, 0.95),
                        "Barrage+",
                    ),
                    TowerLevelSpec::new(
                        40,
                        WeaponSpec::new(
                            26,
                            SimNum::from_num(6.2),
                            ProjectileKind::Ballistic {
                                speed: SimNum::from_num(2.2),
                                arc: SimNum::from_num(0.0),
                            },
                            DamageModel::Direct {
                                amount: 18,
                                hit_chance: 100,
                                crit_chance: 10,
                                crit_bonus: 5,
                                damage_type: DamageType::Kinetic,
                                splash_radius: Some(SimNum::from_num(2.0)),
                                pierce: 2,
                                status: None,
                            },
                        ),
                        PROJECTILE_CANNON_INDEX,
                        Color::srgb(0.95, 0.7, 0.35),
                        Color::srgba(1.0, 0.85, 0.45, 0.95),
                        "Barrage++",
                    ),
                ],
            ),
            TowerKind::Frost => TowerBlueprint::new(
                "Frost",
                "Chilling shards that slow and pierce.",
                65,
                vec![
                    TowerLevelSpec::new(
                        20,
                        WeaponSpec::new(
                            22,
                            SimNum::from_num(4.8),
                            ProjectileKind::Ballistic {
                                speed: SimNum::from_num(2.2),
                                arc: SimNum::from_num(0.0),
                            },
                            DamageModel::Direct {
                                amount: 5,
                                hit_chance: 100,
                                crit_chance: 0,
                                crit_bonus: 0,
                                damage_type: DamageType::Energy,
                                splash_radius: None,
                                pierce: 2,
                                status: None,
                            },
                        ),
                        PROJECTILE_FROST_INDEX,
                        Color::srgb(0.45, 0.8, 0.95),
                        Color::srgba(0.7, 0.95, 1.0, 0.95),
                        "Shard",
                    ),
                    TowerLevelSpec::new(
                        28,
                        WeaponSpec::new(
                            18,
                            SimNum::from_num(5.0),
                            ProjectileKind::Ballistic {
                                speed: SimNum::from_num(2.4),
                                arc: SimNum::from_num(0.0),
                            },
                            DamageModel::Direct {
                                amount: 7,
                                hit_chance: 100,
                                crit_chance: 5,
                                crit_bonus: 3,
                                damage_type: DamageType::Energy,
                                splash_radius: None,
                                pierce: 3,
                                status: None,
                            },
                        ),
                        PROJECTILE_FROST_INDEX,
                        Color::srgb(0.5, 0.88, 1.0),
                        Color::srgba(0.8, 1.0, 1.0, 0.95),
                        "Glacier",
                    ),
                    TowerLevelSpec::new(
                        36,
                        WeaponSpec::new(
                            14,
                            SimNum::from_num(5.4),
                            ProjectileKind::Beam { duration: 6 },
                            DamageModel::Direct {
                                amount: 6,
                                hit_chance: 100,
                                crit_chance: 10,
                                crit_bonus: 4,
                                damage_type: DamageType::Energy,
                                splash_radius: None,
                                pierce: 4,
                                status: None,
                            },
                        ),
                        PROJECTILE_NOVA_INDEX,
                        Color::srgb(0.6, 0.95, 1.0),
                        Color::srgba(0.9, 1.0, 1.0, 0.9),
                        "Blizzard",
                    ),
                ],
            ),
        }
    }

    pub(crate) fn order_rank(self) -> i64 {
        match self {
            TowerKind::Arrow => 0,
            TowerKind::Cannon => 1,
            TowerKind::Frost => 2,
        }
    }
}

#[derive(Clone)]
pub(crate) struct WaveGroup {
    pub lane: usize,
    pub creeps: u32,
    pub hp: i32,
    pub speed: SimNum,
    pub interval: u32,
    pub bounty: i32,
    pub leak_damage: i32,
    pub boss: bool,
    pub regen_per_tick: i32,
    pub post_delay: u32,
}

impl WaveGroup {
    pub(crate) fn new(
        lane: usize,
        creeps: u32,
        hp: i32,
        speed: f32,
        interval: u32,
        bounty: i32,
        leak_damage: i32,
    ) -> Self {
        Self {
            lane,
            creeps,
            hp,
            speed: SimNum::from_num(speed),
            interval,
            bounty,
            leak_damage,
            boss: false,
            regen_per_tick: 0,
            post_delay: 90,
        }
    }

    pub(crate) fn boss(mut self, regen_per_tick: i32) -> Self {
        self.boss = true;
        self.regen_per_tick = regen_per_tick;
        self.post_delay = 210;
        self
    }

    pub(crate) fn with_post_delay(mut self, post_delay: u32) -> Self {
        self.post_delay = post_delay;
        self
    }
}

#[derive(Clone)]
pub(crate) struct WaveDefinition {
    pub name: &'static str,
    pub description: &'static str,
    pub reward: i32,
    pub groups: Vec<WaveGroup>,
}

pub(crate) fn default_waves() -> Vec<WaveDefinition> {
    vec![
        WaveDefinition {
            name: "Scouts",
            description: "Light recon units split across both lanes.",
            reward: 12,
            groups: vec![
                WaveGroup::new(0, 8, 12, 0.20, 35, 7, 1).with_post_delay(90),
                WaveGroup::new(1, 6, 12, 0.22, 38, 7, 1),
            ],
        },
        WaveDefinition {
            name: "Harriers",
            description: "Faster skirmishers probe the upper lane first.",
            reward: 18,
            groups: vec![
                WaveGroup::new(1, 10, 18, 0.24, 30, 8, 1).with_post_delay(120),
                WaveGroup::new(0, 10, 18, 0.22, 32, 8, 1),
            ],
        },
        WaveDefinition {
            name: "Siege Line",
            description: "Armored creeps roll in with heavier plating.",
            reward: 26,
            groups: vec![
                WaveGroup::new(0, 12, 26, 0.23, 34, 10, 2),
                WaveGroup::new(1, 8, 30, 0.23, 36, 11, 2),
            ],
        },
        WaveDefinition {
            name: "Twin Pressure",
            description: "Both lanes push simultaneously.",
            reward: 32,
            groups: vec![
                WaveGroup::new(0, 12, 32, 0.25, 28, 12, 3),
                WaveGroup::new(1, 12, 32, 0.25, 28, 12, 3),
            ],
        },
        WaveDefinition {
            name: "Vanguard",
            description: "Mixed elites with field medics in tow.",
            reward: 38,
            groups: vec![
                WaveGroup::new(1, 14, 36, 0.27, 26, 13, 3).with_post_delay(90),
                WaveGroup::new(0, 14, 38, 0.27, 26, 13, 3),
            ],
        },
        WaveDefinition {
            name: "Apex",
            description: "Boss strider reinforced by escorts.",
            reward: 50,
            groups: vec![
                WaveGroup::new(0, 10, 40, 0.28, 24, 15, 4).with_post_delay(150),
                WaveGroup::new(1, 1, 220, 0.20, 120, 40, 8).boss(4),
            ],
        },
    ]
}
