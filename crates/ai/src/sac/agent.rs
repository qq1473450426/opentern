//! The SAC agent: two critics, their targets, the squashed Gaussian actor and
//! the adaptive entropy temperature.

use crate::config::Config;
use crate::nn::Linear;
use crate::rng::Rng;
use crate::sac::net::{Actor, Critic};
use crate::sac::replay::Transition;

fn ln2pi() -> f32 {
    (2.0 * std::f32::consts::PI).ln()
}

#[derive(Clone, Debug)]
pub struct Sample {
    pub z: Vec<f32>,
    pub action: Vec<f32>,
    pub logp: f32,
    pub mean: Vec<f32>,
    pub logstd: Vec<f32>,
    pub eps: Vec<f32>,
}

#[derive(Clone, Debug, Default)]
pub struct UpdateStats {
    pub critic_loss: f32,
    pub actor_loss: f32,
    pub alpha: f32,
    pub q_mean: f32,
    pub logp_mean: f32,
}

pub struct Agent {
    pub cfg: Config,
    pub actor: Actor,
    pub c1: Critic,
    pub c2: Critic,
    pub t1: Critic,
    pub t2: Critic,
    pub log_alpha: f32,
    m_alpha: f32,
    v_alpha: f32,
    t_alpha: u32,
    pub rng: Rng,
    pub updates: u64,
}

impl Agent {
    pub fn new(cfg: Config) -> Agent {
        let mut rng = Rng::new(cfg.seed);
        let actor = Actor::new(cfg.state_dim, cfg.action_dim, cfg.hidden, &mut rng);
        let c1 = Critic::new(cfg.state_dim, cfg.action_dim, cfg.hidden, &mut rng);
        let c2 = Critic::new(cfg.state_dim, cfg.action_dim, cfg.hidden, &mut rng);
        let mut t1 = Critic::new(cfg.state_dim, cfg.action_dim, cfg.hidden, &mut rng);
        let mut t2 = Critic::new(cfg.state_dim, cfg.action_dim, cfg.hidden, &mut rng);
        t1.copy_from(&c1);
        t2.copy_from(&c2);
        let log_alpha = cfg.alpha_init.max(1e-6).ln();
        Agent {
            actor,
            c1,
            c2,
            t1,
            t2,
            log_alpha,
            m_alpha: 0.0,
            v_alpha: 0.0,
            t_alpha: 0,
            rng,
            updates: 0,
            cfg,
        }
    }

    pub fn alpha(&self) -> f32 {
        self.log_alpha.exp()
    }

    /// Sample an action for exploration (and for the actor loss).
    pub fn sample(&mut self, state: &[f32]) -> Sample {
        let (mean, logstd) = self.actor.forward(state);
        let eps = self.rng.normals(mean.len());
        let mut z = Vec::with_capacity(mean.len());
        let mut action = Vec::with_capacity(mean.len());
        for i in 0..mean.len() {
            let zi = mean[i] + logstd[i].exp() * eps[i];
            z.push(zi);
            action.push(zi.tanh());
        }
        let logp = log_prob(&mean, &logstd, &eps, &z);
        Sample {
            z,
            action,
            logp,
            mean,
            logstd,
            eps,
        }
    }

    /// The deterministic policy's action (what trading uses).
    pub fn act(&self, state: &[f32]) -> Vec<f32> {
        let (mean, _) = self.actor.forward(state);
        mean.into_iter().map(|z| z.tanh()).collect()
    }

    /// One gradient step on a batch. Returns the losses seen.
    pub fn update(&mut self, batch: &[Transition]) -> UpdateStats {
        let n = batch.len();
        if n == 0 {
            return UpdateStats::default();
        }
        let nf = n as f32;
        let alpha = self.alpha();

        // Targets: r + gamma * (min target Q - alpha * logpi) on the next state.
        let mut ys = Vec::with_capacity(n);
        let mut next_logps = Vec::with_capacity(n);
        let mut q_sum = 0.0;
        for t in batch {
            let next = self.sample(&t.next_state);
            let mut x = Vec::with_capacity(t.next_state.len() + next.action.len());
            x.extend_from_slice(&t.next_state);
            x.extend_from_slice(&next.action);
            let q = self.t1.forward(&x).min(self.t2.forward(&x));
            let y = t.reward + self.cfg.gamma * (1.0 - t.done as u8 as f32) * (q - alpha * next.logp);
            ys.push(y);
            next_logps.push(next.logp);
        }

        // Critic gradients.
        let mut g1 = zero_critic_grad(&self.c1);
        let mut g2 = zero_critic_grad(&self.c2);
        let mut critic_loss = 0.0;
        for (t, y) in batch.iter().zip(&ys) {
            let mut x = Vec::with_capacity(t.state.len() + t.action.len());
            x.extend_from_slice(&t.state);
            x.extend_from_slice(&t.action);
            let q1 = self.c1.forward(&x);
            let q2 = self.c2.forward(&x);
            let (e1, e2) = (q1 - y, q2 - y);
            q_sum += 0.5 * (q1 + q2);
            critic_loss += e1 * e1 + e2 * e2;
            let (_, _, cg1) = self.c1.backward(&x, 2.0 * e1 / nf);
            let (_, _, cg2) = self.c2.backward(&x, 2.0 * e2 / nf);
            add_critic_grad(&mut g1, &cg1);
            add_critic_grad(&mut g2, &cg2);
        }
        critic_loss /= 2.0 * nf;
        self.c1.step(&g1, self.cfg.lr_critic);
        self.c2.step(&g2, self.cfg.lr_critic);

        // Actor: maximise Q - alpha * logpi through the reparameterisation.
        let mut dmean = vec![0.0; self.cfg.action_dim];
        let mut dlogstd = vec![0.0; self.cfg.action_dim];
        let mut logp_sum = 0.0;
        let mut actor_loss = 0.0;
        for t in batch {
            let sample = self.sample(&t.state);
            logp_sum += sample.logp;
            let mut x = Vec::with_capacity(t.state.len() + t.action.len());
            x.extend_from_slice(&t.state);
            x.extend_from_slice(&sample.action);
            let q1 = self.c1.forward(&x);
            let q2 = self.c2.forward(&x);
            let (qmin, use_first) = if q1 <= q2 { (q1, true) } else { (q2, false) };
            actor_loss += alpha * sample.logp - qmin;
            let dq = if use_first {
                self.c1.backward(&x, 1.0).1
            } else {
                self.c2.backward(&x, 1.0).1
            };
            for i in 0..self.cfg.action_dim {
                let dq_da = dq[self.cfg.state_dim + i];
                let corr = 2.0 * sample.action[i].tanh();
                let dlogp_dz = -sample.eps[i] / sample.logstd[i].exp() + corr;
                let da_dz = 1.0 - sample.action[i] * sample.action[i];
                // loss = alpha * logp - Q
                let dz = alpha * dlogp_dz - dq_da * da_dz;
                dmean[i] += dz / nf;
                dlogstd[i] += dz * sample.eps[i] * sample.logstd[i].exp() / nf;
            }
        }
        actor_loss /= nf;
        let ag = self.actor.backward(&batch[0].state, &dmean, &dlogstd);
        self.actor.step(&ag, self.cfg.lr_actor);

        // Entropy temperature: keep the policy entropy near target_entropy.
        let logp_mean = logp_sum / nf;
        let target = self.cfg.target_entropy;
        let dlogalpha = -(logp_mean + target);
        self.step_alpha(dlogalpha);
        self.soft_update_targets();
        self.updates += 1;
        UpdateStats {
            critic_loss,
            actor_loss,
            alpha: self.alpha(),
            q_mean: q_sum / nf,
            logp_mean,
        }
    }

    fn step_alpha(&mut self, grad: f32) {
        let (b1, b2, eps) = (0.9, 0.999, 1e-8);
        self.t_alpha += 1;
        let t = self.t_alpha as f32;
        self.m_alpha = b1 * self.m_alpha + (1.0 - b1) * grad;
        self.v_alpha = b2 * self.v_alpha + (1.0 - b2) * grad * grad;
        let m = self.m_alpha / (1.0 - b1.powf(t));
        let v = self.v_alpha / (1.0 - b2.powf(t));
        self.log_alpha -= self.cfg.lr_alpha * m / (v.sqrt() + eps);
        self.log_alpha = self.log_alpha.clamp(-10.0, 2.0);
    }

    fn soft_update_targets(&mut self) {
        let tau = self.cfg.tau;
        self.t1.lerp_to(&self.c1, tau);
        self.t2.lerp_to(&self.c2, tau);
    }

    /// Mean squared TD error of the current critics on a held-out set, with
    /// the actor's deterministic next action. Lower is better; the trainer
    /// uses it to decide whether a candidate may replace the live model.
    pub fn td_loss(&self, batch: &[Transition]) -> f32 {
        if batch.is_empty() {
            return 0.0;
        }
        let mut sum = 0.0;
        for t in batch {
            let (next_mean, _) = self.actor.forward(&t.next_state);
            let next_action: Vec<f32> = next_mean.into_iter().map(|z| z.tanh()).collect();
            let mut next = Vec::with_capacity(t.next_state.len() + next_action.len());
            next.extend_from_slice(&t.next_state);
            next.extend_from_slice(&next_action);
            let q_next = self.t1.forward(&next).min(self.t2.forward(&next));
            let y = t.reward + self.cfg.gamma * (1.0 - t.done as u8 as f32) * q_next;
            let mut cur = Vec::with_capacity(t.state.len() + t.action.len());
            cur.extend_from_slice(&t.state);
            cur.extend_from_slice(&t.action);
            let q = 0.5 * (self.c1.forward(&cur) + self.c2.forward(&cur));
            sum += (q - y) * (q - y);
        }
        sum / batch.len() as f32
    }

    /// Save every weight and the temperature into a flat little-endian blob.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(b"OPAI1");
        push_f32(&mut out, self.log_alpha);
        for lin in [
            &self.actor.l1,
            &self.actor.l2,
            &self.actor.mean,
            &self.actor.logstd,
            &self.c1.l1,
            &self.c1.l2,
            &self.c1.out,
            &self.c2.l1,
            &self.c2.l2,
            &self.c2.out,
            &self.t1.l1,
            &self.t1.l2,
            &self.t1.out,
            &self.t2.l1,
            &self.t2.l2,
            &self.t2.out,
        ] {
            for v in &lin.w {
                push_f32(&mut out, *v);
            }
            for v in &lin.b {
                push_f32(&mut out, *v);
            }
        }
        out
    }

    /// Load weights written by to_bytes into a fresh agent. None if the blob
    /// doesn't fit this config (an old model after a dimension change).
    pub fn from_bytes(cfg: Config, bytes: &[u8]) -> Option<Agent> {
        if bytes.len() < 6 || &bytes[..5] != b"OPAI1" {
            return None;
        }
        let mut agent = Agent::new(cfg.clone());
        let mut at = 5usize;
        agent.log_alpha = read_f32(bytes, &mut at)?;
        let read_lin = |lin: &mut Linear, at: &mut usize| -> Option<()> {
            for v in lin.w.iter_mut() {
                *v = read_f32(bytes, at)?;
            }
            for v in lin.b.iter_mut() {
                *v = read_f32(bytes, at)?;
            }
            Some(())
        };
        read_lin(&mut agent.actor.l1, &mut at)?;
        read_lin(&mut agent.actor.l2, &mut at)?;
        read_lin(&mut agent.actor.mean, &mut at)?;
        read_lin(&mut agent.actor.logstd, &mut at)?;
        read_lin(&mut agent.c1.l1, &mut at)?;
        read_lin(&mut agent.c1.l2, &mut at)?;
        read_lin(&mut agent.c1.out, &mut at)?;
        read_lin(&mut agent.c2.l1, &mut at)?;
        read_lin(&mut agent.c2.l2, &mut at)?;
        read_lin(&mut agent.c2.out, &mut at)?;
        agent.t1.copy_from(&agent.c1);
        agent.t2.copy_from(&agent.c2);
        Some(agent)
    }
}

fn log_prob(mean: &[f32], logstd: &[f32], eps: &[f32], z: &[f32]) -> f32 {
    let mut s = 0.0;
    for i in 0..mean.len() {
        let a = z[i].tanh();
        let corr = (1.0 - a * a).max(1e-12).ln();
        s += -0.5 * eps[i] * eps[i] - logstd[i] - 0.5 * ln2pi() - corr;
    }
    s
}

fn push_f32(out: &mut Vec<u8>, v: f32) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn read_f32(bytes: &[u8], at: &mut usize) -> Option<f32> {
    let end = *at + 4;
    let arr: [u8; 4] = bytes.get(*at..end)?.try_into().ok()?;
    *at = end;
    Some(f32::from_le_bytes(arr))
}

fn zero_critic_grad(c: &Critic) -> crate::sac::net::CriticGrad {
    crate::sac::net::CriticGrad {
        l1: crate::nn::Grad::zero(&c.l1),
        l2: crate::nn::Grad::zero(&c.l2),
        out: crate::nn::Grad::zero(&c.out),
    }
}

fn add_critic_grad(acc: &mut crate::sac::net::CriticGrad, g: &crate::sac::net::CriticGrad) {
    acc.l1.add(&g.l1);
    acc.l2.add(&g.l2);
    acc.out.add(&g.out);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config;

    fn transitions() -> Vec<Transition> {
        (0..24)
            .map(|i| {
                let x = i as f32 * 0.1;
                let state = vec![x.sin(), x.cos(), x * 0.1, 0.0, 0.5, -0.2, 0.1, 0.0];
                let next = vec![x.sin() * 0.9, x.cos(), x * 0.09, 0.01, 0.5, -0.2, 0.1, 0.0];
                Transition {
                    state: state.clone(),
                    action: vec![0.1, -0.2],
                    // done, so the target is just the reward and the test
                    // measures whether the critics learn it.
                    reward: 2.0 * state[0] - state[1],
                    next_state: next,
                    done: true,
                }
            })
            .collect()
    }

    #[test]
    fn the_td_loss_falls_with_training() {
        let mut agent = Agent::new(config::small());
        let batch = transitions();
        let before = agent.td_loss(&batch);
        for _ in 0..80 {
            agent.update(&batch[..16]);
        }
        let after = agent.td_loss(&batch);
        assert!(after < before, "td loss {before} -> {after}");
    }

    #[test]
    fn actions_and_save_load_round_trip() {
        let agent = Agent::new(config::small());
        let state = vec![0.1; 8];
        let action = agent.act(&state);
        assert!(action.iter().all(|v| (-1.0..=1.0).contains(v)));
        let bytes = agent.to_bytes();
        let loaded = Agent::from_bytes(config::small(), &bytes).expect("same shape");
        let same = loaded.act(&state);
        for (a, b) in action.iter().zip(&same) {
            assert!((a - b).abs() < 1e-6);
        }
    }
}
