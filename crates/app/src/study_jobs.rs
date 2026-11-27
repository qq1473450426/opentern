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
        for k in 0..self.max {
            let jobs = job_rx.clone();
            let out = done_tx.clone();
            let wake = self.wake.clone();
            let _ = std::thread::Builder::new()
                .name(format!("study-{k}"))
                // A deep Pine script recurses a long way.
                .stack_size(32 << 20)
                .spawn(move || {
                    for job in jobs {
                        let inst = run(&job);
                        if inst.is_none() {
                            crate::diag::crumb(format!(
                                "a study on chart {} panicked while running on a worker",
                                job.chart
                            ));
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
                        wake();
                    }
                });
        }
        self.pool = Some(Pool { tx, rx, running: 0 });
    }

    /// How many more runs can start now.
    pub fn spare(&self) -> usize {
        match &self.pool {
            Some(p) => self.max.saturating_sub(p.running),
            None => self.max,
        }
    }

    pub fn submit(&mut self, job: Job) {
        self.ensure_pool();
        if let Some(p) = &mut self.pool
            && p.tx.send(job).is_ok()
        {
            p.running += 1;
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
