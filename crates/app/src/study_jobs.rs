//! Whole-history study runs on worker threads.
//!
//! A script's first run (and any rerun after new history, new inputs or a
//! feed's first load) replays every bar: a heavy one takes a good part of a
//! second on a chart with lower-timeframe reads. Running that in a frame
//! froze the UI, and with four charts it froze the window. The jobs here run
//! those instances on worker threads; the chart keeps drawing its old outputs
//! and swaps the new ones in when they arrive.

use opentern_core::{Bar, Timeframe};
use opentern_series::study::{Factory, Inputs, Instance};
use std::sync::Arc;

/// One study's whole-history run, handed to a worker.
pub struct Job {
    /// The chart the result is for, and the study in it.
    pub chart: u64,
    pub uid: u64,
    /// The study's generation when the job was made. New bars, new inputs or
    /// a changed source bump it: a result for an older generation is dropped.
    pub generation: u64,
    pub meta: &'static opentern_series::study::Meta,
    pub inputs: Inputs,
    pub factory: Factory,
    pub bars: Vec<Bar>,
    pub sessions: Vec<bool>,
    pub tf: Timeframe,
}

/// A finished run, or None when the script panicked on the worker.
pub struct Done {
    pub chart: u64,
    pub uid: u64,
    pub generation: u64,
    pub inst: Option<Instance>,
}

/// The worker pool behind [`Job`]. Threads start with the first job: tests
/// and drills make many short-lived apps and shouldn't pay for a pool each.
pub struct Jobs {
    wake: Arc<dyn Fn() + Send + Sync>,
    max: usize,
    pool: Option<Pool>,
}

struct Pool {
    tx: crossbeam_channel::Sender<Job>,
    rx: crossbeam_channel::Receiver<Done>,
    running: usize,
}

impl Jobs {
    /// `wake` asks the window to paint: a finished run usually lands between
    /// frames, and the app draws the old outputs until it hears about it.
    pub fn new(wake: Arc<dyn Fn() + Send + Sync>) -> Jobs {
        // One core left for the UI thread, at most four workers: a big Pine
        // replay is memory-hungry, and four charts' worth is plenty.
        let max = std::thread::available_parallelism()
            .map(|n| n.get().saturating_sub(1).clamp(1, 4))
            .unwrap_or(2);
        Jobs { wake, max, pool: None }
    }

    fn ensure_pool(&mut self) {
        if self.pool.is_some() {
            return;
        }
        let (tx, job_rx) = crossbeam_channel::unbounded::<Job>();
        let (done_tx, rx) = crossbeam_channel::unbounded::<Done>();
        let mut spawned = 0usize;
        for k in 0..self.max {
            let jobs = job_rx.clone();
            let out = done_tx.clone();
            let wake = self.wake.clone();
            let spawned_thread = std::thread::Builder::new()
                .name(format!("study-{k}"))
                // A deep Pine script recurses a long way.
                .stack_size(32 << 20)
                .spawn(move || {
                    for job in jobs {
                        let inst = run(&job);
                        if inst.is_none() {
                            // Logging must not take the worker down with it.
                            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                crate::diag::crumb(format!(
                                    "a study on chart {} panicked while running on a worker",
                                    job.chart
                                ));
                            }));
                        }
                        let done = Done {
                            chart: job.chart,
                            uid: job.uid,
                            generation: job.generation,
                            inst,
                        };
                        if out.send(done).is_err() {
                            break;
                        }
                        // A window that is closing must not kill the worker.
                        let w = wake.clone();
                        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || w()));
                    }
                });
            match spawned_thread {
                Ok(_) => spawned += 1,
                Err(e) => crate::diag::crumb(format!("couldn't start a study worker: {e}")),
            }
        }
        if spawned == 0 {
            // Nothing can run: leave the pool closed and say why once. The
            // studies stay stale (spare() == 0 would re-try every frame).
            crate::diag::crumb("no study worker could start: script runs stay stale");
            self.max = 0;
            return;
        }
        self.max = spawned;
        self.pool = Some(Pool { tx, rx, running: 0 });
    }

    /// How many more runs can start now.
    pub fn spare(&self) -> usize {
        match &self.pool {
            Some(p) => self.max.saturating_sub(p.running),
            None => self.max,
        }
    }

    /// Queues a run; false when no worker could be started or left.
    pub fn submit(&mut self, job: Job) -> bool {
        self.ensure_pool();
        match &mut self.pool {
            Some(p) if p.tx.send(job).is_ok() => {
                p.running += 1;
                true
            }
            _ => false,
        }
    }

    /// Whether a worker has a run in flight.
    pub fn busy(&self) -> bool {
        self.pool.as_ref().is_some_and(|p| p.running > 0)
    }

    /// Finished runs, since the last call.
    pub fn poll(&mut self) -> Vec<Done> {
        let mut done = Vec::new();
        if let Some(p) = &mut self.pool {
            while let Ok(d) = p.rx.try_recv() {
                p.running = p.running.saturating_sub(1);
                done.push(d);
            }
        }
        done
    }
}

/// Runs one job on the calling thread: the workers use this, and so do the
/// tests that check the scheduling without waiting for threads.
pub(crate) fn run(job: &Job) -> Option<Instance> {
    // A script that panics must not take the app down (the frame's crash
    // shield doesn't cover a worker).
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut inst = Instance::with_factory(job.meta, &job.inputs, job.factory.clone());
        inst.recompute(&job.bars, &job.sessions, job.tf);
        inst
    }))
    .ok()
}
#[cfg(test)]
mod tests {
    use super::*;
    use opentern_core::{Bar, Timeframe};

    /// The pool starts with the first job, runs it and hands the instance
    /// back with the chart/uid/generation it was made for.
    #[test]
    fn the_pool_runs_a_job_and_hands_it_back() {
        let mut jobs = Jobs::new(std::sync::Arc::new(|| {}));
        let script = opentern_pine::compile(
            "//@version=6\nindicator(\"t\")\nplot(close * 2)",
            "t.pine",
            opentern_pine::Env::default(),
        )
        .unwrap();
        let tf = Timeframe::parse("1h").unwrap();
        let bars: Vec<Bar> = (0..20)
            .map(|k| Bar {
                time: k as i64 * 3_600_000,
                open: 100.0,
                high: 101.0,
                low: 99.0,
                close: 100.0 + k as f64,
                volume: 1.0,
            })
            .collect();
        let n = bars.len();
        let job = Job {
            chart: 1,
            uid: 2,
            generation: 3,
            meta: script.meta(),
            inputs: Inputs::default(),
            factory: script.factory(),
            bars,
            sessions: vec![false; n],
            tf,
        };
        assert!(jobs.submit(job));
        assert!(jobs.busy());
        let mut done = None;
        for _ in 0..300 {
            if let Some(d) = jobs.poll().into_iter().next() {
                done = Some(d);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let done = done.expect("a finished run");
        assert_eq!((done.chart, done.uid, done.generation), (1, 2, 3));
        assert!(done.inst.is_some());
        assert!(!jobs.busy());
    }
}
