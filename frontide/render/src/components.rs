use bevy_ecs::prelude::*;
use hashbrown::HashMap;
use smallvec::SmallVec;

/// Stable identifier bridging authoritative snapshots and render proxies.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct NetEntityId(pub u64);

/// Marker component tying a Bevy entity to a network entity identifier.
#[derive(Component, Clone, Copy, Debug)]
pub struct RenderProxy {
    pub net_id: NetEntityId,
}

/// Transform interpolation policy parameters.
#[derive(Clone, Copy, Debug)]
pub struct TransformPolicy {
    pub position_snap_distance: f32,
    pub rotation_snap_radians: f32,
}

impl Default for TransformPolicy {
    fn default() -> Self {
        Self {
            position_snap_distance: 2.0,
            rotation_snap_radians: 120.0_f32.to_radians(),
        }
    }
}

/// Scalar interpolation behaviour.
#[derive(Clone, Copy, Debug)]
pub enum ScalarMode {
    Step,
    Linear,
    Smooth,
}

#[derive(Clone, Copy, Debug)]
pub struct ScalarPolicy {
    pub mode: ScalarMode,
    pub clamp: Option<(f32, f32)>,
}

impl ScalarPolicy {
    pub fn step() -> Self {
        Self {
            mode: ScalarMode::Step,
            clamp: None,
        }
    }

    pub fn linear() -> Self {
        Self {
            mode: ScalarMode::Linear,
            clamp: None,
        }
    }

    pub fn smooth() -> Self {
        Self {
            mode: ScalarMode::Smooth,
            clamp: None,
        }
    }
}

impl Default for ScalarPolicy {
    fn default() -> Self {
        Self::linear()
    }
}

/// Animation blending parameters.
#[derive(Clone, Copy, Debug)]
pub struct AnimPolicy {
    pub crossfade_ms: u32,
}

impl Default for AnimPolicy {
    fn default() -> Self {
        Self { crossfade_ms: 120 }
    }
}

/// Component describing per-entity interpolation behaviour.
#[derive(Component, Debug)]
pub struct InterpConfig {
    pub transform: TransformPolicy,
    pub scalar_defaults: ScalarPolicy,
    pub scalar_overrides: HashMap<&'static str, ScalarPolicy>,
    pub anim: AnimPolicy,
}

impl Default for InterpConfig {
    fn default() -> Self {
        Self {
            transform: TransformPolicy::default(),
            scalar_defaults: ScalarPolicy::default(),
            scalar_overrides: HashMap::new(),
            anim: AnimPolicy::default(),
        }
    }
}

impl InterpConfig {
    /// Registers an override for a specific scalar channel.
    pub fn with_scalar_override(mut self, name: &'static str, policy: ScalarPolicy) -> Self {
        self.scalar_overrides.insert(name, policy);
        self
    }

    /// Resolves the appropriate scalar policy for the provided channel.
    pub fn scalar_policy(&self, name: &'static str) -> ScalarPolicy {
        self.scalar_overrides
            .get(name)
            .copied()
            .unwrap_or(self.scalar_defaults)
    }
}

/// Marker component applying render-layer transform interpolation.
#[derive(Component, Debug, Default)]
pub struct RenderTransform;

/// Entry describing a scalar channel that should be driven by the render layer.
#[derive(Clone, Copy, Debug)]
pub struct ScalarChannel {
    pub name: &'static str,
    pub value: f32,
    pub policy: Option<ScalarPolicy>,
}

impl ScalarChannel {
    /// Creates a channel that uses the entity's interpolation config for tuning.
    pub fn new(name: &'static str) -> Self {
        Self {
            name,
            value: 0.0,
            policy: None,
        }
    }

    /// Creates a channel that always applies the provided policy.
    pub fn with_policy(name: &'static str, policy: ScalarPolicy) -> Self {
        Self {
            name,
            value: 0.0,
            policy: Some(policy),
        }
    }
}

/// Component storing scalar channels updated by the render timeline.
#[derive(Component, Debug, Default)]
pub struct RenderScalarChannels {
    pub entries: SmallVec<[ScalarChannel; 4]>,
}

/// Component storing the current interpolated animation state for an entity.
#[derive(Component, Debug)]
pub struct RenderAnimState {
    /// Active clip identifier.
    pub clip: Option<&'static str>,
    /// Normalized time for the active clip.
    pub normalized_time: f32,
    /// Previous clip used for crossfades.
    pub blend_from: Option<&'static str>,
    /// Weight applied to the previous clip (1 → all previous, 0 → no previous).
    pub blend_weight: f32,
    pub blend_timer: f32,
    pub blend_duration: f32,
}

impl Default for RenderAnimState {
    fn default() -> Self {
        Self {
            clip: None,
            normalized_time: 0.0,
            blend_from: None,
            blend_weight: 0.0,
            blend_timer: 0.0,
            blend_duration: 0.0,
        }
    }
}

/// Global settings controlling render timeline behaviour.
#[derive(Clone, Debug, Resource)]
pub struct RenderSettings {
    pub delay_ms: u32,
    pub min_delay_ms: u32,
    pub max_delay_ms: u32,
    pub max_extrapolation_ms: u32,
    pub jitter_buffer_ms: u32,
    pub hard_resync_gap_ms: u32,
    pub history_ms: u32,
    pub catchup_threshold_ms: u32,
    pub catchup_max_speed: f32,
}

impl Default for RenderSettings {
    fn default() -> Self {
        Self {
            delay_ms: 120,
            min_delay_ms: 50,
            max_delay_ms: 200,
            max_extrapolation_ms: 80,
            jitter_buffer_ms: 40,
            hard_resync_gap_ms: 250,
            history_ms: 2_000,
            catchup_threshold_ms: 60,
            catchup_max_speed: 1.5,
        }
    }
}
