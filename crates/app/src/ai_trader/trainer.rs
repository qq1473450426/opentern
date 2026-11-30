//! The candidate trainer: SAC updates on a background thread, so a batch's
//! backprop never lands in the chart's frame.
//!
//! The thread owns a candidate agent, copied from the live model. The app
//! sends it a training batch and a held-out validation batch; the thread
//! returns the update's losses, the candidate's validation loss and its
//! weights. The app only swaps the candidate into the live model when the
//! validation loss improves, so a bad batch cannot change what trades.

use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::thread::JoinHandle;

use opentern_ai::config::Config;
use opentern_ai::sac::{Agent, Transition, UpdateStats};

enum Msg {
    Train {
        batch: Vec<Transition>,
        validation: Vec<Transition>,
    },
    Adopt(Vec<u8>),
    Stop,
}

pub struct Report {
    pub stats: UpdateStats,
    pub candidate_loss: f32,
    pub weights: Vec<u8>,
    pub updates: u64,
}

pub struct Trainer {
    tx: Sender<Msg>,
    rx: Receiver<Report>,
    join: Option<JoinHandle<()>>,
    /// Updates the candidate thread has done since it started.
    pub updates: u64,
}

impl Trainer {
    /// Start the thread with the live model's weights.
    pub fn spawn(cfg: &Config, live: &[u8]) -> Trainer {
        let (tx, inbox) = channel();
        let (outbox, rx) = channel();
        let cfg = cfg.clone();
        let live = live.to_vec();
        let join = std::thread::Builder::new()
            .name("ai-trainer".into())
            .spawn(move || run(cfg, live, inbox, outbox))
            .ok();
        Trainer {
            tx,
            rx,
            join,
            updates: 0,
        }
    }

    /// Queue one update. False when the thread is gone.
    pub fn train(&mut self, batch: Vec<Transition>, validation: Vec<Transition>) -> bool {
        self.tx.send(Msg::Train { batch, validation }).is_ok()
    }

    /// Replace the candidate with these weights (after a rejection streak, so
    /// the candidate does not drift away from what trades).
    pub fn adopt(&mut self, weights: Vec<u8>) {
        let _ = self.tx.send(Msg::Adopt(weights));
    }

    /// A finished update, if one is waiting.
    pub fn poll(&mut self) -> Option<Report> {
        match self.rx.try_recv() {
            Ok(r) => {
                self.updates = r.updates;
                Some(r)
            }
            Err(TryRecvError::Empty | TryRecvError::Disconnected) => None,
        }
    }
}

impl Drop for Trainer {
    fn drop(&mut self) {
        let _ = self.tx.send(Msg::Stop);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

fn run(cfg: Config, initial: Vec<u8>, rx: Receiver<Msg>, tx: Sender<Report>) {
    let mut agent = Agent::from_bytes(cfg.clone(), &initial).unwrap_or_else(|| Agent::new(cfg.clone()));
    let mut updates = 0u64;
    while let Ok(msg) = rx.recv() {
        match msg {
            Msg::Train { batch, validation } => {
                if batch.is_empty() {
                    continue;
                }
                let stats = agent.update(&batch);
                let candidate_loss = agent.td_loss(&validation);
                updates += 1;
                let report = Report {
                    stats,
                    candidate_loss,
                    weights: agent.to_bytes(),
                    updates,
                };
                if tx.send(report).is_err() {
                    break;
                }
            }
            Msg::Adopt(weights) => {
                if let Some(fresh) = Agent::from_bytes(cfg.clone(), &weights) {
                    agent = fresh;
                }
            }
            Msg::Stop => break,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use opentern_ai::config;

    fn transitions() -> Vec<Transition> {
        (0..16)
            .map(|i| {
                let x = i as f32 * 0.1;
                Transition {
                    state: vec![x.sin(), x.cos(), 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
                    action: vec![0.0, 0.0],
                    reward: 0.01 * i as f32,
                    next_state: vec![x.sin(), x.cos(), 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
                    done: true,
                }
            })
            .collect()
    }

    #[test]
    fn the_thread_trains_and_returns_loadable_weights() {
        let cfg = config::small();
        let live = Agent::new(cfg.clone()).to_bytes();
        let mut trainer = Trainer::spawn(&cfg, &live);
        assert!(trainer.train(transitions(), transitions()));
        let mut report = None;
        for _ in 0..300 {
            if let Some(r) = trainer.poll() {
                report = Some(r);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let report = report.expect("a training report");
        assert!(report.stats.critic_loss.is_finite());
        assert!(report.candidate_loss.is_finite());
        assert_eq!(trainer.updates, 1);
        assert!(Agent::from_bytes(cfg, &report.weights).is_some());
        // Dropping joins the thread (the test would otherwise leak it).
    }
}
