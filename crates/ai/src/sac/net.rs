//! The actor and twin critics: two hidden layers each, ReLU, as in the design.

use crate::nn::{Grad, Linear, relu, relu_back};
use crate::rng::Rng;

pub struct Actor {
    pub l1: Linear,
    pub l2: Linear,
    pub mean: Linear,
    pub logstd: Linear,
}

pub struct ActorGrad {
    pub l1: Grad,
    pub l2: Grad,
    pub mean: Grad,
    pub logstd: Grad,
}

impl Actor {
    pub fn new(state_dim: usize, action_dim: usize, hidden: usize, rng: &mut Rng) -> Actor {
        Actor {
            l1: Linear::new(state_dim, hidden, rng),
            l2: Linear::new(hidden, hidden, rng),
            mean: Linear::new(hidden, action_dim, rng),
            logstd: Linear::new(hidden, action_dim, rng),
        }
    }

    fn hidden(&self, x: &[f32]) -> (Vec<f32>, Vec<f32>, Vec<f32>, Vec<f32>) {
        let pre1 = self.l1.forward(x);
        let h1 = relu(&pre1);
        let pre2 = self.l2.forward(&h1);
        let h2 = relu(&pre2);
        (pre1, h1, pre2, h2)
    }

    /// (mean, log_std), the latter clamped for numerical comfort.
    pub fn forward(&self, x: &[f32]) -> (Vec<f32>, Vec<f32>) {
        let (_, _, _, h2) = self.hidden(x);
        let mean = self.mean.forward(&h2);
        let logstd = self
            .logstd
            .forward(&h2)
            .into_iter()
            .map(|v| v.clamp(-5.0, 2.0))
            .collect();
        (mean, logstd)
    }

    pub fn backward(&self, x: &[f32], dmean: &[f32], dlogstd: &[f32]) -> ActorGrad {
        let (pre1, h1, pre2, h2) = self.hidden(x);
        let mut mean_g = Grad::zero(&self.mean);
        let mut logstd_g = Grad::zero(&self.logstd);
        let dh_mean = self.mean.backward(&h2, dmean, &mut mean_g);
        let dh_log = self.logstd.backward(&h2, dlogstd, &mut logstd_g);
        let mut dh2 = dh_mean;
        for (a, b) in dh2.iter_mut().zip(dh_log) {
            *a += b;
        }
        let dpre2 = relu_back(&pre2, &dh2);
        let mut l2_g = Grad::zero(&self.l2);
        let dh1 = self.l2.backward(&h1, &dpre2, &mut l2_g);
        let dpre1 = relu_back(&pre1, &dh1);
        let mut l1_g = Grad::zero(&self.l1);
        self.l1.backward(x, &dpre1, &mut l1_g);
        ActorGrad {
            l1: l1_g,
            l2: l2_g,
            mean: mean_g,
            logstd: logstd_g,
        }
    }

    pub fn step(&mut self, g: &ActorGrad, lr: f32) {
        self.l1.step(&g.l1, lr);
        self.l2.step(&g.l2, lr);
        self.mean.step(&g.mean, lr);
        self.logstd.step(&g.logstd, lr);
    }

    /// Copy every weight (used when building a candidate or a target).
    pub fn copy_from(&mut self, src: &Actor) {
        self.l1.copy_from(&src.l1);
        self.l2.copy_from(&src.l2);
        self.mean.copy_from(&src.mean);
        self.logstd.copy_from(&src.logstd);
    }
}

pub struct Critic {
    pub l1: Linear,
    pub l2: Linear,
    pub out: Linear,
}

pub struct CriticGrad {
    pub l1: Grad,
    pub l2: Grad,
    pub out: Grad,
}

impl Critic {
    pub fn new(state_dim: usize, action_dim: usize, hidden: usize, rng: &mut Rng) -> Critic {
        Critic {
            l1: Linear::new(state_dim + action_dim, hidden, rng),
            l2: Linear::new(hidden, hidden, rng),
            out: Linear::new(hidden, 1, rng),
        }
    }

    fn hidden(&self, x: &[f32]) -> (Vec<f32>, Vec<f32>, Vec<f32>, Vec<f32>) {
        let pre1 = self.l1.forward(x);
        let h1 = relu(&pre1);
        let pre2 = self.l2.forward(&h1);
        let h2 = relu(&pre2);
        (pre1, h1, pre2, h2)
    }

    pub fn forward(&self, x: &[f32]) -> f32 {
        let (_, _, _, h2) = self.hidden(x);
        self.out.forward(&h2)[0]
    }

    /// Q and its gradient with respect to the input.
    pub fn backward(&self, x: &[f32], dq: f32) -> (f32, Vec<f32>, CriticGrad) {
        let (pre1, h1, pre2, h2) = self.hidden(x);
        let q = self.out.forward(&h2)[0];
        let mut out_g = Grad::zero(&self.out);
        let dh2 = self.out.backward(&h2, &[dq], &mut out_g);
        let dpre2 = relu_back(&pre2, &dh2);
        let mut l2_g = Grad::zero(&self.l2);
        let dh1 = self.l2.backward(&h1, &dpre2, &mut l2_g);
        let dpre1 = relu_back(&pre1, &dh1);
        let mut l1_g = Grad::zero(&self.l1);
        let dx = self.l1.backward(x, &dpre1, &mut l1_g);
        (
            q,
            dx,
            CriticGrad {
                l1: l1_g,
                l2: l2_g,
                out: out_g,
            },
        )
    }

    pub fn step(&mut self, g: &CriticGrad, lr: f32) {
        self.l1.step(&g.l1, lr);
        self.l2.step(&g.l2, lr);
        self.out.step(&g.out, lr);
    }

    pub fn copy_from(&mut self, src: &Critic) {
        self.l1.copy_from(&src.l1);
        self.l2.copy_from(&src.l2);
        self.out.copy_from(&src.out);
    }

    pub fn lerp_to(&mut self, src: &Critic, tau: f32) {
        self.l1.lerp_to(&src.l1, tau);
        self.l2.lerp_to(&src.l2, tau);
        self.out.lerp_to(&src.out, tau);
    }
}
