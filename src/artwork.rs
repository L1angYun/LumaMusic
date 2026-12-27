//! Keep visible covers resident, discard superseded full-size cover requests.
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::mpsc::Receiver,
};

pub struct Cache<T> {
    entries: HashMap<PathBuf, (u64, T)>,
    capacity: usize,
    clock: u64,
}
impl<T> Cache<T> {
    pub fn new(capacity: usize) -> Self {
        Self {
            entries: HashMap::new(),
            capacity: capacity.max(1),
            clock: 0,
        }
    }
    pub fn get(&mut self, path: &Path) -> Option<&T> {
        let (age, item) = self.entries.get_mut(path)?;
        self.clock = self.clock.wrapping_add(1);
        *age = self.clock;
        Some(item)
    }
    pub fn insert(&mut self, path: PathBuf, item: T) {
        if self.entries.len() >= self.capacity && !self.entries.contains_key(&path) {
            if let Some(old) = self
                .entries
                .iter()
                .min_by_key(|(_, v)| v.0)
                .map(|(p, _)| p.clone())
            {
                self.entries.remove(&old);
            }
        }
        self.clock = self.clock.wrapping_add(1);
        self.entries.insert(path, (self.clock, item));
    }
}
pub fn latest<T>(rx: &Receiver<T>) -> Option<T> {
    let first = rx.recv().ok()?;
    Some(rx.try_iter().last().unwrap_or(first))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn coldest_only_is_replaced() {
        let mut c = Cache::new(2);
        c.insert("first".into(), 1);
        c.insert("second".into(), 2);
        assert_eq!(c.get(Path::new("first")), Some(&1));
        c.insert("third".into(), 3);
        assert_eq!(c.get(Path::new("first")), Some(&1));
        assert!(c.get(Path::new("second")).is_none());
        c.insert("first".into(), 4);
        assert_eq!(c.get(Path::new("third")), Some(&3));
    }
    #[test]
    fn rapid_track_changes_collapse_to_latest() {
        let (tx, rx) = std::sync::mpsc::channel();
        for n in 0..1000 {
            tx.send(n).unwrap()
        }
        drop(tx);
        assert_eq!(latest(&rx), Some(999));
        assert!(latest(&rx).is_none());
    }
}
