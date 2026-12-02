//! Candidate training on a background thread.
//!
//! The thread owns a copy of the live SAC agent. The console sends it a
//! training batch and a held-out validation batch; the thread updates and
//! returns the candidate's losses and weights. Only a candidate whose
//! validation TD loss is lower than the live model's replaces it, so a bad
//! batch never changes what trades.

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
    pub updates: u64,
}

impl Trainer {
    pub fn spawn(cfg: &Config, live: &[u8]) -> Trainer {
        let (tx, inbox) = channel();
        let (outbox, rx) = channel();
        let cfg = cfg.clone();
        let live = live.to_vec();
        let join = std::thread::Builder::new()
            .name("ai-deck-trainer".into())
            .spawn(move || run(cfg, live, inbox, outbox))
            .ok();
        Trainer {
            tx,
            rx,
            join,
            updates: 0,
        }
    }

    pub fn train(&mut self, batch: Vec<Transition>, validation: Vec<Transition>) -> bool {
        self.tx.send(Msg::Train { batch, validation }).is_ok()
    }

    pub fn adopt(&mut self, weights: Vec<u8>) {
        let _ = self.tx.send(Msg::Adopt(weights));
    }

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
                if tx
                    .send(Report {
                        stats,
                        candidate_loss,
                        weights: agent.to_bytes(),
                        updates,
                    })
                    .is_err()
                {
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
    fn the_thread_trains_and_hands_back_loadable_weights() {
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
        let report = report.expect("a report");
        assert!(report.stats.critic_loss.is_finite());
        assert!(report.candidate_loss.is_finite());
        assert_eq!(trainer.updates, 1);
        assert!(Agent::from_bytes(cfg, &report.weights).is_some());
    }
}
