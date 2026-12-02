//! Where keystrokes go: to their own session, or, while a workspace types
//! together, to every session in it. Shared with the terminals' write sinks,
//! which run off the UI thread.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

type Writer = Box<dyn Fn(Vec<u8>) + Send + Sync>;

#[derive(Default)]
pub struct Typing {
    writers: HashMap<String, Writer>,
    /// Sessions that type together; empty when each types alone.
    together: Vec<String>,
}

pub type Shared = Arc<Mutex<Typing>>;

impl Typing {
    pub fn add(&mut self, id: String, write: Writer) {
        self.writers.insert(id, write);
    }

    pub fn remove(&mut self, id: &str) {
        self.writers.remove(id);
        self.together.retain(|t| t != id);
    }

    pub fn set_together(&mut self, ids: Vec<String>) {
        self.together = ids;
    }

    /// Bytes typed in session `from`.
    pub fn send(&self, from: &str, bytes: Vec<u8>) {
        if !self.together.iter().any(|t| t == from) {
            if let Some(w) = self.writers.get(from) {
                w(bytes);
            }
            return;
        }
        for id in &self.together {
            if let Some(w) = self.writers.get(id) {
                w(bytes.clone());
            }
        }
    }
}

/// A poisoned lock still holds usable writers.
pub fn lock(typing: &Shared) -> std::sync::MutexGuard<'_, Typing> {
    typing.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn send(typing: &Shared, from: &str, bytes: Vec<u8>) {
    lock(typing).send(from, bytes);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn log() -> (Arc<Mutex<Vec<String>>>, impl Fn(&str) -> Writer) {
        let log = Arc::new(Mutex::new(Vec::new()));
        let l = log.clone();
        (log, move |id: &str| {
            let (l, id) = (l.clone(), id.to_owned());
            Box::new(move |b: Vec<u8>| l.lock().unwrap().push(format!("{id}:{}", String::from_utf8(b).unwrap())))
        })
    }

    #[test]
    fn alone_or_together() {
        let (log, w) = log();
        let mut t = Typing::default();
        for id in ["a", "b", "c"] {
            t.add(id.into(), w(id));
        }
        t.send("a", b"x".to_vec());
        t.set_together(vec!["a".into(), "b".into()]);
        t.send("b", b"y".to_vec());
        t.send("c", b"z".to_vec());
        t.remove("a");
        t.send("b", b"w".to_vec());
        assert_eq!(*log.lock().unwrap(), ["a:x", "a:y", "b:y", "c:z", "b:w"]);
    }
}
