use std::collections::{HashMap, HashSet};
use std::path::Path;
pub struct Resume {
    pub queue: Vec<usize>,
    pub current: Option<usize>,
    pub seconds: f32,
}
pub fn restore<'a>(
    tracks: impl IntoIterator<Item = (&'a Path, f32)>,
    saved: impl IntoIterator<Item = &'a Path>,
    last: Option<&Path>,
    seconds: f32,
) -> Resume {
    let tracks: Vec<_> = tracks.into_iter().collect();
    let by_path: HashMap<_, _> = tracks.iter().enumerate().map(|(i, t)| (t.0, i)).collect();
    let mut seen = HashSet::new();
    let mut queue: Vec<_> = saved
        .into_iter()
        .filter_map(|p| by_path.get(p).copied())
        .filter(|id| seen.insert(*id))
        .collect();
    if queue.is_empty() {
        queue.extend(0..tracks.len())
    }
    let restored = last.and_then(|p| by_path.get(p).copied());
    if let Some(id) = restored
        && !queue.contains(&id)
    {
        queue.insert(0, id);
    }
    let current = restored.or_else(|| queue.first().copied());
    let seconds = restored
        .filter(|&i| seconds.is_finite() && seconds >= 1. && seconds + 1. < tracks[i].1)
        .map(|_| seconds)
        .unwrap_or_default();
    Resume {
        queue,
        current,
        seconds,
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preserves_order_after_reindex() {
        let a = Path::new("a");
        let b = Path::new("b");
        let c = Path::new("c");
        let r = restore([(b, 12.), (a, 20.)], [a, c, b, a], Some(b), 5.0);
        assert_eq!(r.current, Some(0));
        assert_eq!(r.queue, [1, 0]);
        assert_eq!(r.seconds, 5.);
    }
    #[test]
    fn invalid_and_finished_tracks_restart_at_zero() {
        let a = Path::new("a");
        for pos in [-1., f32::NAN, 19.6, 25.] {
            assert_eq!(restore([(a, 20.)], [], Some(a), pos).seconds, 0.);
        }
        let r = restore([(a, 15.)], [], Some(Path::new("gone")), 6.);
        assert_eq!(r.seconds, 0.);
        assert_eq!(r.queue, [0]);
        assert!(restore([], [], None, 1.).current.is_none());
    }
}
