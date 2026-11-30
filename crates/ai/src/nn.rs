//! A tiny dense layer and Adam, enough for the SAC networks.

use crate::rng::Rng;

/// One fully connected layer. It owns its Adam state so a network can be
/// stepped in place; target networks are copies whose Adam state is unused.
#[derive(Clone, Debug)]
pub struct Linear {
    pub nin: usize,
    pub nout: usize,
    pub w: Vec<f32>,
    pub b: Vec<f32>,
    pub mw: Vec<f32>,
    pub vw: Vec<f32>,
    pub mb: Vec<f32>,
    pub vb: Vec<f32>,
    /// Adam step count for this layer.
    pub t: u32,
}

#[derive(Clone, Debug, Default)]
pub struct Grad {
    pub w: Vec<f32>,
    pub b: Vec<f32>,
}

impl Grad {
    pub fn zero(lin: &Linear) -> Grad {
        Grad {
            w: vec![0.0; lin.w.len()],
            b: vec![0.0; lin.b.len()],
        }
    }

    pub fn add(&mut self, other: &Grad) {
        for (a, b) in self.w.iter_mut().zip(&other.w) {
            *a += *b;
        }
        for (a, b) in self.b.iter_mut().zip(&other.b) {
            *a += *b;
        }
    }

    pub fn scale(&mut self, k: f32) {
        for a in &mut self.w {
            *a *= k;
        }
        for a in &mut self.b {
            *a *= k;
        }
    }
}

impl Linear {
    pub fn new(nin: usize, nout: usize, rng: &mut Rng) -> Linear {
        let limit = (6.0 / (nin + nout) as f32).sqrt();
        let w = (0..nin * nout).map(|_| rng.range(-limit, limit)).collect();
        Linear {
            nin,
            nout,
            w,
            b: vec![0.0; nout],
            mw: vec![0.0; nin * nout],
            vw: vec![0.0; nin * nout],
            mb: vec![0.0; nout],
            vb: vec![0.0; nout],
            t: 0,
        }
    }

    pub fn forward(&self, x: &[f32]) -> Vec<f32> {
        assert_eq!(x.len(), self.nin);
        let mut y = self.b.clone();
        for (o, y_o) in y.iter_mut().enumerate() {
            let row = &self.w[o * self.nin..(o + 1) * self.nin];
            *y_o += row.iter().zip(x).map(|(w, x)| w * x).sum::<f32>();
        }
        y
    }

    /// Backprop from dy; returns d/dx and accumulates d/dw, d/db in g.
    pub fn backward(&self, x: &[f32], dy: &[f32], g: &mut Grad) -> Vec<f32> {
        let mut dx = vec![0.0; self.nin];
        for (o, &d) in dy.iter().enumerate() {
            if d == 0.0 {
                continue;
            }
            g.b[o] += d;
            let row = o * self.nin;
            for i in 0..self.nin {
                g.w[row + i] += d * x[i];
                dx[i] += d * self.w[row + i];
            }
        }
        dx
    }

    pub fn step(&mut self, g: &Grad, lr: f32) {
        let (b1, b2, eps): (f32, f32, f32) = (0.9, 0.999, 1e-8);
        self.t += 1;
        let t = self.t as f32;
        let c1 = 1.0 - b1.powf(t);
        let c2 = 1.0 - b2.powf(t);
        for i in 0..self.w.len() {
            let grad = g.w[i];
            self.mw[i] = b1 * self.mw[i] + (1.0 - b1) * grad;
            self.vw[i] = b2 * self.vw[i] + (1.0 - b2) * grad * grad;
            let m = self.mw[i] / c1;
            let v = self.vw[i] / c2;
            self.w[i] -= lr * m / (v.sqrt() + eps);
        }
        for i in 0..self.b.len() {
            let grad = g.b[i];
            self.mb[i] = b1 * self.mb[i] + (1.0 - b1) * grad;
            self.vb[i] = b2 * self.vb[i] + (1.0 - b2) * grad * grad;
            let m = self.mb[i] / c1;
            let v = self.vb[i] / c2;
            self.b[i] -= lr * m / (v.sqrt() + eps);
        }
    }

    pub fn copy_from(&mut self, src: &Linear) {
        self.w.copy_from_slice(&src.w);
        self.b.copy_from_slice(&src.b);
    }

    /// Blend src into this layer by tau (Polyak target update).
    pub fn lerp_to(&mut self, src: &Linear, tau: f32) {
        for (a, b) in self.w.iter_mut().zip(&src.w) {
            *a = (1.0 - tau) * *a + tau * *b;
        }
        for (a, b) in self.b.iter_mut().zip(&src.b) {
            *a = (1.0 - tau) * *a + tau * *b;
        }
    }
}

pub fn relu(x: &[f32]) -> Vec<f32> {
    x.iter().map(|v| v.max(0.0)).collect()
}

/// d/dinput of a ReLU given the pre-activation x and the incoming gradient.
pub fn relu_back(x: &[f32], dy: &[f32]) -> Vec<f32> {
    dy.iter()
        .enumerate()
        .map(|(i, d)| if x[i] > 0.0 { *d } else { 0.0 })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_linear_layer_learns_a_line() {
        let mut rng = Rng::new(3);
        let mut lin = Linear::new(1, 1, &mut rng);
        // Fit y = 2x + 1.
        for _ in 0..2000 {
            let xs = [-1.0f32, 0.0, 1.0];
            let mut g = Grad::zero(&lin);
            for x in xs {
                let y = lin.forward(&[x])[0];
                let target = 2.0 * x + 1.0;
                lin.backward(&[x], &[2.0 * (y - target)], &mut g);
            }
            g.scale(1.0 / 3.0);
            lin.step(&g, 0.05);
        }
        assert!((lin.forward(&[0.5])[0] - 2.0).abs() < 0.05);
    }
}
