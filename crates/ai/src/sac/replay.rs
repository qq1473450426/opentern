use std::collections::VecDeque;

use crate::rng::Rng;

/// One (state, action, reward, next state, done) experience.
#[derive(Clone, Debug)]
pub struct Transition {
    pub state: Vec<f32>,
    pub action: Vec<f32>,
    pub reward: f32,
    pub next_state: Vec<f32>,
    pub done: bool,
}

/// The local replay buffer: a ring of transitions, sampled uniformly.
pub struct ReplayBuffer {
    capacity: usize,
    data: VecDeque<Transition>,
    rng: Rng,
}

impl ReplayBuffer {
    pub fn new(capacity: usize, seed: u64) -> ReplayBuffer {
        ReplayBuffer {
            capacity: capacity.max(1),
            data: VecDeque::new(),
            rng: Rng::new(seed),
        }
    }

    pub fn len(&self) -> usize {
        self.data.len()
    }

    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    pub fn push(&mut self, t: Transition) {
        if self.data.len() == self.capacity {
            self.data.pop_front();
        }
        self.data.push_back(t);
    }

    pub fn clear(&mut self) {
        self.data.clear();
    }

    /// Uniformly sample up to n transitions (clones: a training batch is small).
    pub fn sample(&mut self, n: usize) -> Vec<Transition> {
        let n = n.min(self.data.len());
        if n == 0 {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(n);
        for _ in 0..n {
            let i = self.rng.usize(self.data.len());
            out.push(self.data[i].clone());
        }
        out
    }

    /// Every transition, oldest first (export/debug).
    pub fn iter(&self) -> impl Iterator<Item = &Transition> {
        self.data.iter()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(i: f32) -> Transition {
        Transition {
            state: vec![i],
            action: vec![i],
            reward: i,
            next_state: vec![i],
            done: false,
        }
    }

    #[test]
    fn the_buffer_wraps_and_keeps_the_newest() {
        let mut b = ReplayBuffer::new(3, 1);
        for i in 0..5 {
            b.push(t(i as f32));
        }
        assert_eq!(b.len(), 3);
        let first = b.iter().next().unwrap().reward;
        assert_eq!(first, 2.0);
    }

    #[test]
    fn sampling_returns_whole_transitions() {
        let mut b = ReplayBuffer::new(10, 2);
        for i in 0..10 {
            b.push(t(i as f32));
        }
        let batch = b.sample(5);
        assert_eq!(batch.len(), 5);
        for x in batch {
            assert_eq!(x.state, x.next_state);
            assert_eq!(x.reward, x.action[0]);
        }
        assert!(b.sample(100).len() == 10);
    }
}
