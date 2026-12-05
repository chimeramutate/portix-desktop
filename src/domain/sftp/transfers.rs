//! The transfer queue: jobs, their order and state, and which names clash.
//! Running a job is `transfer_run`.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::domain::sftp::files::{Entry, base_name};

/// How long finished jobs stay in the list once nothing is left to do.
pub const CLEAR_AFTER: Duration = Duration::from_secs(20);

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Direction {
    Upload,
    Download,
}

impl Direction {
    pub fn label(self) -> &'static str {
        match self {
            Direction::Upload => "Local -> Remote",
            Direction::Download => "Remote -> Local",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum JobState {
    Queued,
    Running,
    Done,
    Failed(String),
    Cancelled,
}

impl JobState {
    fn ended(&self) -> bool {
        !matches!(self, JobState::Queued | JobState::Running)
    }
}

#[derive(Clone)]
pub struct Job {
    pub id: u64,
    pub tab: u64,
    pub name: String,
    pub direction: Direction,
    pub source: String,
    pub target_dir: String,
    pub sftp_id: String,
    /// The user confirmed replacing what is at the target; otherwise an existing target fails the job.
    pub replace: bool,
    pub state: JobState,
    pub bytes: (u64, u64),
    pub files: (usize, usize),
    pub cancel: Arc<AtomicBool>,
}

/// Jobs that transfer at the same time; the rest wait their turn.
pub const RUNNING_AT_ONCE: usize = 3;

#[derive(Default)]
pub struct Queue {
    pub jobs: Vec<Job>,
    next_id: u64,
    pub idle_since: Option<Instant>,
}

impl Queue {
    pub fn push(&mut self, tab: u64, sftp_id: String, direction: Direction, source: String, target_dir: String, replace: bool) -> u64 {
        self.next_id += 1;
        let name = base_name(&source);
        self.jobs.push(Job {
            id: self.next_id,
            tab,
            name,
            direction,
            source,
            target_dir,
            sftp_id,
            replace,
            state: JobState::Queued,
            bytes: (0, 0),
            files: (0, 0),
            cancel: Arc::default(),
        });
        self.idle_since = None;
        self.next_id
    }

    /// The next queued job, while fewer than `RUNNING_AT_ONCE` run.
    pub fn start_next(&mut self) -> Option<&mut Job> {
        if self.jobs.iter().filter(|j| j.state == JobState::Running).count() >= RUNNING_AT_ONCE {
            return None;
        }
        let job = self.jobs.iter_mut().find(|j| j.state == JobState::Queued)?;
        job.state = JobState::Running;
        Some(job)
    }

    pub fn finish(&mut self, id: u64, result: Result<(), String>, now: Instant) {
        if let Some(j) = self.jobs.iter_mut().find(|j| j.id == id) {
            j.state = match result {
                _ if j.cancel.load(Ordering::Relaxed) => JobState::Cancelled,
                Ok(()) => JobState::Done,
                Err(e) => JobState::Failed(e),
            };
        }
        self.mark_idle(now);
    }

    pub fn cancel(&mut self, id: u64) {
        if let Some(j) = self.jobs.iter_mut().find(|j| j.id == id) {
            cancel_job(j);
        }
    }

    pub fn cancel_tab(&mut self, tab: u64) {
        self.jobs.iter_mut().filter(|j| j.tab == tab).for_each(cancel_job);
    }

    pub fn fail_session(&mut self, sftp_id: &str, msg: &str) {
        for j in self.jobs.iter_mut().filter(|j| j.sftp_id == sftp_id && j.state == JobState::Queued) {
            j.state = JobState::Failed(msg.into());
        }
    }

    pub fn clear_if_idle(&mut self, now: Instant) -> bool {
        self.mark_idle(now);
        let clear = !self.jobs.is_empty() && self.idle_since.is_some_and(|t| now.duration_since(t) >= CLEAR_AFTER);
        if clear {
            self.jobs.clear();
            self.idle_since = None;
        }
        clear
    }

    // The clock starts when the last running/queued job ends, and restarts if more work arrives.
    fn mark_idle(&mut self, now: Instant) {
        if self.jobs.iter().all(|j| j.state.ended()) {
            self.idle_since.get_or_insert(now);
        } else {
            self.idle_since = None;
        }
    }
}

fn cancel_job(j: &mut Job) {
    match j.state {
        JobState::Queued => j.state = JobState::Cancelled,
        JobState::Running => j.cancel.store(true, Ordering::Relaxed),
        _ => {}
    }
}

/// Names that already exist in `existing` (the ".." row never counts).
pub fn conflicts(names: &[String], existing: &[Entry]) -> Vec<String> {
    names.iter().filter(|n| existing.iter().any(|e| e.name != ".." && &e.name == *n)).cloned().collect()
}

pub enum Progress {
    Bytes(u64, u64),
    File(usize, usize),
    /// A folder download still listing its tree: files found so far.
    Scan(usize),
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn e(name: &str, dir: bool) -> crate::domain::sftp::files::Entry {
        crate::domain::sftp::files::Entry { name: name.into(), path: format!("/{name}"), is_dir: dir, size: 0, modified: 0, mode: None, owner: None }
    }

    fn push(q: &mut Queue, tab: u64, sid: &str) -> u64 {
        q.push(tab, sid.into(), Direction::Upload, "/s".into(), "/t".into(), false)
    }

    fn state(q: &Queue, id: u64) -> JobState {
        q.jobs.iter().find(|j| j.id == id).unwrap().state.clone()
    }

    #[test]
    fn direction_labels() {
        assert_eq!(Direction::Upload.label(), "Local -> Remote");
        assert_eq!(Direction::Download.label(), "Remote -> Local");
    }

    #[test]
    fn queue_runs_in_order_and_clears_when_idle() {
        let mut q = Queue::default();
        let (a, b, c) = (push(&mut q, 1, "s"), push(&mut q, 1, "s"), push(&mut q, 1, "s"));
        let (d, e) = (push(&mut q, 1, "s"), push(&mut q, 1, "s"));
        assert_eq!(q.start_next().unwrap().id, a);
        assert_eq!(q.start_next().unwrap().id, b);
        assert_eq!(q.start_next().unwrap().id, c);
        assert!(q.start_next().is_none(), "three at once");
        q.cancel(d);
        assert_eq!(state(&q, d), JobState::Cancelled);
        let t = Instant::now();
        q.finish(a, Ok(()), t);
        assert_eq!(q.start_next().unwrap().id, e);
        q.finish(b, Ok(()), t);
        q.finish(e, Ok(()), t);
        assert!(!q.clear_if_idle(t + Duration::from_secs(100)));
        q.finish(c, Err("x".into()), t);
        assert_eq!(state(&q, c), JobState::Failed("x".into()));
        assert!(!q.clear_if_idle(t + Duration::from_secs(19)));
        assert!(q.clear_if_idle(t + Duration::from_secs(20)));
        assert!(q.jobs.is_empty());
    }

    #[test]
    fn cancel_running_sets_flag() {
        let mut q = Queue::default();
        let a = push(&mut q, 1, "s");
        q.start_next();
        q.cancel(a);
        assert!(q.jobs[0].cancel.load(std::sync::atomic::Ordering::Relaxed));
        assert_eq!(q.jobs[0].state, JobState::Running);
        q.finish(a, Err("cancelled".into()), Instant::now());
        assert_eq!(state(&q, a), JobState::Cancelled);
    }

    #[test]
    fn cancel_tab_and_fail_session() {
        let mut q = Queue::default();
        let (a, b, c) = (push(&mut q, 1, "s1"), push(&mut q, 2, "s2"), push(&mut q, 2, "s1"));
        q.cancel_tab(2);
        assert_eq!(state(&q, a), JobState::Queued);
        assert_eq!(state(&q, b), JobState::Cancelled);
        assert_eq!(state(&q, c), JobState::Cancelled);
        let d = push(&mut q, 3, "s1");
        let f = push(&mut q, 3, "s9");
        q.fail_session("s1", "gone");
        assert_eq!(state(&q, a), JobState::Failed("gone".into()));
        assert_eq!(state(&q, d), JobState::Failed("gone".into()));
        assert_eq!(state(&q, f), JobState::Queued);
        assert_eq!(state(&q, c), JobState::Cancelled);
    }

    #[test]
    fn conflicts_only_existing_names() {
        let existing = vec![e("..", true), e("a", false), e("b", true)];
        let names = vec!["a".to_string(), "c".into(), "b".into()];
        assert_eq!(conflicts(&names, &existing), ["a", "b"]);
        assert!(conflicts(&["..".to_string()], &existing).is_empty());
    }



}
