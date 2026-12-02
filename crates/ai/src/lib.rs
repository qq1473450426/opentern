//! Opentern AI Trader: one local Soft Actor-Critic agent.
//!
//! The crate is deliberately dependency-light. It holds the parts that can be
//! tested without a window: the SAC networks and replay buffer, the fixed-size
//! state built from chart snapshots, the continuous action mapped through risk
//! limits, an independent paper account, and the learning loop. The app crate
//! fills the snapshots from its charts and draws the panel.

pub mod action;
pub mod config;
pub mod learning;
pub mod nn;
pub mod paper;
pub mod reward;
pub mod risk;
pub mod rng;
pub mod sac;
pub mod snapshot;
pub mod state;

pub use config::Config;
pub use snapshot::{ChartSnapshot, IndicatorSnapshot, PlotSnapshot};
