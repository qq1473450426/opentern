//! The decision trace: what came in, what the skills said, what SAC chose,
//! why the gate allowed or refused it, and what the paper account did.

use std::collections::VecDeque;
use std::path::Path;

use serde::{Deserialize, Serialize};

pub const MAX_RECORDS: usize = 500;

/// What the decision ended as, for the log's groups.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Outcome {
    #[default]
    Decision,
    Open,
    Hold,
    Reject,
    Close,
}

/// The Log tab's mode: all decisions, or one outcome.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum LogFilter {
    #[default]
    All,
    Open,
    Hold,
    Reject,
}

impl LogFilter {
    pub const ALL: [LogFilter; 4] = [LogFilter::All, LogFilter::Open, LogFilter::Hold, LogFilter::Reject];

    pub fn accepts(self, outcome: Outcome) -> bool {
        match self {
            LogFilter::All => true,
            LogFilter::Open => matches!(outcome, Outcome::Open | Outcome::Close),
            LogFilter::Hold => outcome == Outcome::Hold,
            LogFilter::Reject => outcome == Outcome::Reject,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum LogKind {
    Input,
    Skill,
    Sac,
    Risk,
    Exec,
    Train,
    System,
}

impl LogKind {
    pub fn label(self) -> &'static str {
        match self {
            LogKind::Input => "INPUT",
            LogKind::Skill => "SKILL",
            LogKind::Sac => "SAC",
            LogKind::Risk => "RISK",
            LogKind::Exec => "EXEC",
            LogKind::Train => "TRAIN",
            LogKind::System => "SYSTEM",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DecisionRecord {
    pub at_ms: i64,
    pub bar_time: i64,
    pub model_version: u32,
    pub kind: LogKind,
    #[serde(default)]
    pub outcome: Outcome,
    pub message: String,
    pub detail: String,
    pub action: String,
    pub confidence: f32,
    pub risk: String,
    pub reject_reason: Option<String>,
    pub execution: String,
    pub latency_ms: f32,
    pub reward: f32,
    pub equity: f32,
}

impl DecisionRecord {
    pub fn new(kind: LogKind, bar_time: i64, message: impl Into<String>) -> DecisionRecord {
        DecisionRecord {
            at_ms: jiff_now_ms(),
            bar_time,
            model_version: 1,
            kind,
            outcome: Outcome::Decision,
            message: message.into(),
            detail: String::new(),
            action: String::new(),
            confidence: 0.0,
            risk: String::new(),
            reject_reason: None,
            execution: String::new(),
            latency_ms: 0.0,
            reward: 0.0,
            equity: 0.0,
        }
    }
}

fn jiff_now_ms() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}

#[derive(Clone, Debug, Default)]
pub struct DecisionLog {
    pub records: VecDeque<DecisionRecord>,
    pub decisions: u64,
    pub opens: u64,
    pub holds: u64,
    pub rejects: u64,
}

impl DecisionLog {
    pub fn push(&mut self, record: DecisionRecord) {
        self.records.push_back(record);
        while self.records.len() > MAX_RECORDS {
            self.records.pop_front();
        }
    }

    pub fn decision(&mut self, record: DecisionRecord) {
        self.decisions += 1;
        match record.execution.as_str() {
            "opened" => self.opens += 1,
            "rejected" => self.rejects += 1,
            _ => self.holds += 1,
        }
        self.push(record);
    }

    /// Read back the tail of an exported log (the newest MAX_RECORDS).
    pub fn load(&mut self, path: &Path) {
        let Ok(text) = std::fs::read_to_string(path) else {
            return;
        };
        let mut rows: Vec<DecisionRecord> = text.lines().filter_map(|l| serde_json::from_str(l).ok()).collect();
        if rows.len() > MAX_RECORDS {
            rows = rows.split_off(rows.len() - MAX_RECORDS);
        }
        for r in &rows {
            match r.execution.as_str() {
                "opened" => self.opens += 1,
                "rejected" => self.rejects += 1,
                "hold" | "closed" => self.holds += 1,
                _ => {}
            }
        }
        self.decisions = rows.len() as u64;
        self.records = rows.into();
    }

    /// JSON Lines, one record per line, under the workspace ai folder.
    pub fn export(&self, path: &Path) -> std::io::Result<usize> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let mut body = String::new();
        for r in &self.records {
            body.push_str(&serde_json::to_string(r).unwrap_or_default());
            body.push('\n');
        }
        std::fs::write(path, body)?;
        Ok(self.records.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_log_counts_and_exports() {
        let mut log = DecisionLog::default();
        let mut r = DecisionRecord::new(LogKind::Sac, 1, "test");
        r.execution = "opened".into();
        log.decision(r);
        let mut r = DecisionRecord::new(LogKind::Risk, 1, "no");
        r.execution = "rejected".into();
        log.decision(r);
        assert_eq!((log.decisions, log.opens, log.rejects), (2, 1, 1));
        let path = std::env::temp_dir().join(format!("opentern-ai-log-{}.jsonl", std::process::id()));
        assert_eq!(log.export(&path).unwrap(), 2);
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text.lines().count(), 2);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn the_cap_drops_the_oldest() {
        let mut log = DecisionLog::default();
        for i in 0..MAX_RECORDS + 5 {
            log.push(DecisionRecord::new(LogKind::Input, i as i64, "x"));
        }
        assert_eq!(log.records.len(), MAX_RECORDS);
        assert_eq!(log.records.front().unwrap().bar_time, 5);
    }
}
