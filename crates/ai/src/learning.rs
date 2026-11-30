//! Training loop: buffer experiences, update a candidate agent off the trading
//! path, and only replace the live model when a candidate validates.

use std::path::Path;

use crate::config::Config;
use crate::sac::{Agent, ReplayBuffer, Transition, UpdateStats};

pub struct Learner {
    pub cfg: Config,
    pub agent: Agent,
    pub replay: ReplayBuffer,
    pub updates: u64,
    /// The best validation score a saved model reached.
    pub best_score: f32,
}

impl Learner {
    pub fn new(cfg: Config) -> Learner {
        let replay = ReplayBuffer::new(cfg.buffer_capacity, cfg.seed ^ 0x9E37);
        Learner {
            agent: Agent::new(cfg.clone()),
            cfg,
            replay,
            updates: 0,
            best_score: f32::NEG_INFINITY,
        }
    }

    pub fn observe(&mut self, t: Transition) {
        self.replay.push(t);
    }

    pub fn ready(&self) -> bool {
        self.replay.len() >= self.cfg.batch_size
    }

    /// One update when the buffer has a batch. Returns the losses.
    pub fn train_once(&mut self) -> Option<UpdateStats> {
        if !self.ready() {
            return None;
        }
        let batch = self.replay.sample(self.cfg.batch_size);
        let stats = self.agent.update(&batch);
        self.updates += 1;
        Some(stats)
    }

    /// The deterministic action the live model would take now.
    pub fn act(&self, state: &[f32]) -> Vec<f32> {
        self.agent.act(state)
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(path, self.agent.to_bytes())
    }

    /// Load a checkpoint into the live agent. False if the file is missing or
    /// was written for another state/action shape.
    pub fn load(&mut self, path: &Path) -> bool {
        let Ok(bytes) = std::fs::read(path) else {
            return false;
        };
        match Agent::from_bytes(self.cfg.clone(), &bytes) {
            Some(agent) => {
                self.agent = agent;
                true
            }
            None => false,
        }
    }

    /// Save only a model that beats the best validation score so far.
    pub fn save_best(&mut self, score: f32, path: &Path) -> bool {
        if score <= self.best_score {
            return false;
        }
        if self.save(path).is_ok() {
            self.best_score = score;
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config;

    fn transition(i: f32) -> Transition {
        let state = vec![i, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
        Transition {
            state: state.clone(),
            action: vec![0.1, 0.2],
            reward: i,
            next_state: state,
            done: false,
        }
    }

    #[test]
    fn learning_waits_for_a_batch_then_updates() {
        let cfg = config::small();
        let mut l = Learner::new(cfg.clone());
        for i in 0..cfg.batch_size - 1 {
            l.observe(transition(i as f32 * 0.01));
        }
        assert!(!l.ready());
        assert!(l.train_once().is_none());
        l.observe(transition(0.1));
        assert!(l.ready());
        let stats = l.train_once().expect("an update");
        assert!(stats.critic_loss.is_finite());
        assert_eq!(l.updates, 1);
    }

    #[test]
    fn a_checkpoint_round_trips_and_best_only_moves_up() {
        let mut l = Learner::new(config::small());
        let state = vec![0.1; 8];
        let before = l.act(&state);
        let dir = std::env::temp_dir().join("opentern-ai-test-model.bin");
        assert!(l.save(&dir).is_ok());
        let mut other = Learner::new(config::small());
        assert!(other.load(&dir));
        let after = other.act(&state);
        for (a, b) in before.iter().zip(&after) {
            assert!((a - b).abs() < 1e-6);
        }
        assert!(l.save_best(1.0, &dir));
        assert!(!l.save_best(0.5, &dir));
        let _ = std::fs::remove_file(&dir);
    }
}
