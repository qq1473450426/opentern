use serde::{Deserialize, Serialize};

use crate::state::STATE_DIM;

/// Everything the SAC agent and its learning loop need. These are the
/// tutorial defaults; the panel can change the ones marked `pub`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Config {
    pub state_dim: usize,
    pub action_dim: usize,
    pub hidden: usize,
    pub batch_size: usize,
    pub buffer_capacity: usize,
    pub gamma: f32,
    pub tau: f32,
    pub lr_actor: f32,
    pub lr_critic: f32,
    pub lr_alpha: f32,
    /// The starting entropy temperature.
    pub alpha_init: f32,
    /// Target entropy; -action_dim unless set.
    pub target_entropy: f32,
    pub seed: u64,
    /// One decision per closed bar by default.
    pub decide_every_bars: i64,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            state_dim: STATE_DIM,
            action_dim: 5,
            hidden: 128,
            batch_size: 256,
            buffer_capacity: 100_000,
            gamma: 0.99,
            tau: 0.005,
            lr_actor: 3e-4,
            lr_critic: 3e-4,
            lr_alpha: 3e-4,
            alpha_init: 0.2,
            target_entropy: -5.0,
            seed: 0x5AC0_FFEE,
            decide_every_bars: 1,
        }
    }
}

/// A small config for tests and for dry runs: fewer units, a short buffer.
#[cfg(test)]
pub fn small() -> Config {
    Config {
        state_dim: 8,
        action_dim: 2,
        hidden: 16,
        batch_size: 16,
        buffer_capacity: 64,
        gamma: 0.9,
        tau: 0.01,
        lr_actor: 3e-3,
        lr_critic: 3e-3,
        lr_alpha: 3e-3,
        alpha_init: 0.2,
        target_entropy: -2.0,
        seed: 7,
        decide_every_bars: 1,
    }
}
