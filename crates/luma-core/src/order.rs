use std::{
    collections::{HashSet, VecDeque},
    hash::Hash,
};

/// Restore the requested occurrence of a track after queue reindexing.
/// A removed occurrence falls back to the first surviving row of that track.
pub fn locate<K: Copy + Eq + Hash>(
    order: &[K],
    current: Option<K>,
    occurrence: usize,
) -> Option<usize> {
    let current = current?;
    let mut matches = order
        .iter()
        .enumerate()
        .filter_map(|(slot, &id)| (id == current).then_some(slot));
    let first = matches.next()?;
    if occurrence == 0 {
        Some(first)
    } else {
        matches.nth(occurrence - 1).or(Some(first))
    }
}

#[derive(Clone, Copy)]
struct Entry<K> {
    id: K,
    slot: usize,
}

impl<K: Copy + Eq + Hash> Entry<K> {
    fn resolve(self, order: &[K]) -> Option<usize> {
        if order.get(self.slot) == Some(&self.id) {
            Some(self.slot)
        } else {
            locate(order, Some(self.id), 0)
        }
    }
}

pub struct Shuffle<K: Copy + Eq + Hash = usize> {
    /// The playable row in the original queue, including repeated songs.
    pub slot: Option<usize>,
    back: VecDeque<Entry<K>>,
    remaining: Vec<Entry<K>>,
    next: Option<K>,
}

// An empty queue has no implicit track, so K need not implement Default.
impl<K: Copy + Eq + Hash> Default for Shuffle<K> {
    fn default() -> Self {
        Self {
            slot: None,
            back: VecDeque::new(),
            remaining: Vec::new(),
            next: None,
        }
    }
}

impl<K: Copy + Eq + Hash> Shuffle<K> {
    pub fn clear(&mut self) {
        *self = Self::default();
    }
    pub fn enqueue(&mut self, id: K) {
        self.next = Some(id);
    }
    fn remember(&mut self, entry: Entry<K>) {
        const MAX_HISTORY: usize = 512;
        if self.back.len() == MAX_HISTORY {
            self.back.pop_front();
        }
        self.back.push_back(entry);
    }

    fn shuffled_slot(
        &mut self,
        order: &[K],
        current: Entry<K>,
        prev: bool,
        manual: Option<usize>,
    ) -> usize {
        if prev {
            while let Some(old) = self.back.pop_back() {
                if old.id != current.id
                    && let Some(slot) = old.resolve(order)
                {
                    self.remaining
                        .retain(|e| e.id != old.id && e.id != current.id);
                    self.remaining.push(current);
                    return slot;
                }
            }
            return current.slot;
        }

        if self.remaining.is_empty() {
            // Deduplicate just this shuffle round. The starting track counts
            // as played in the first round, even if the first step is manual.
            let mut seen = HashSet::new();
            if self.back.is_empty() {
                seen.insert(current.id);
            }
            self.remaining.extend(
                order
                    .iter()
                    .enumerate()
                    .filter_map(|(slot, &id)| seen.insert(id).then_some(Entry { id, slot })),
            );
            fastrand::shuffle(&mut self.remaining);
            if self.remaining.len() > 1 && self.remaining.last().is_some_and(|e| e.id == current.id)
            {
                let last = self.remaining.len() - 1;
                self.remaining.swap(0, last);
            }
        }
        if let Some(slot) = manual {
            self.remaining.retain(|e| e.id != order[slot]);
            self.remember(current);
            return slot;
        }
        while let Some(entry) = self.remaining.pop() {
            if entry.id != current.id
                && let Some(slot) = entry.resolve(order)
            {
                self.remember(current);
                return slot;
            }
        }
        current.slot
    }
}

/// Move just one available occurrence to the next position. Other copies in
/// a deliberately repeated playlist must survive this action.
pub fn play_next<K: Copy + Eq + Hash>(
    order: &mut Vec<K>,
    current: Option<K>,
    id: K,
    state: &mut Shuffle<K>,
) {
    if current == Some(id) {
        return;
    }
    let mut slot = state
        .slot
        .filter(|&i| order.get(i).copied() == current && current.is_some())
        .or_else(|| locate(order, current, 0));
    let start = slot.map_or(0, |s| s + 1);
    if let Some(existing) = order[start..]
        .iter()
        .position(|&v| v == id)
        .map(|n| n + start)
        .or_else(|| order[..start].iter().rposition(|&v| v == id))
    {
        order.remove(existing);
        if existing < start {
            slot = slot.and_then(|s| s.checked_sub(1));
        }
    }
    order.insert(slot.map_or(0, |s| s + 1), id);
    state.slot = slot;
    state.enqueue(id);
}

pub fn step<K: Copy + Eq + Hash>(
    order: &[K],
    current: K,
    prev: bool,
    mode: u8,
    natural: bool,
    state: &mut Shuffle<K>,
) -> Option<K> {
    if order.is_empty() {
        state.clear();
        return None;
    }
    let edge = if prev { order.len() - 1 } else { 0 };
    let position = state
        .slot
        .filter(|&i| order.get(i) == Some(&current))
        .or_else(|| locate(order, Some(current), 0));
    let manual = if prev {
        None
    } else {
        state
            .next
            .take()
            .filter(|&id| id != current)
            .and_then(|id| {
                // The inserted row may have an earlier twin in the queue.
                let start = position.map_or(0, |slot| slot + 1);
                order[start..]
                    .iter()
                    .position(|&v| v == id)
                    .map(|i| start + i)
                    .or_else(|| locate(&order[..start], Some(id), 0))
            })
    };
    let slot = match (position, manual) {
        (None, _) => manual.unwrap_or(edge),
        (Some(i), _) if mode == 2 => state.shuffled_slot(
            order,
            Entry {
                id: current,
                slot: i,
            },
            prev,
            manual,
        ),
        (_, Some(slot)) => slot,
        (Some(i), _) if mode == 1 && natural => i,
        (Some(i), _) if prev && i > 0 => i - 1,
        (Some(i), _) if !prev && i + 1 < order.len() => i + 1,
        (Some(i), _) if mode == 3 && natural => {
            state.slot = Some(i);
            return None;
        }
        _ => edge,
    };
    state.slot = Some(slot);
    Some(order[slot])
}

#[cfg(test)]
mod tests {
    use super::{Shuffle, locate, play_next, step};

    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    enum Track {
        Local(usize),
        Server(usize),
    }
    use Track::{Local, Server};

    #[test]
    fn mixed_play_next_keeps_the_other_copy_and_the_selected_local_row() {
        let (local, server) = (Local(0), Server(0));
        for mode in 0..=3 {
            let mut q = vec![server, local, Local(1), local, Local(2), server];
            let mut state = Shuffle {
                slot: locate(&q, Some(local), 1),
                ..Default::default()
            };
            play_next(&mut q, Some(local), server, &mut state);
            assert_eq!(q, [server, local, Local(1), local, server, Local(2)]);
            assert_eq!(state.slot, Some(3));
            assert_eq!(locate(&q, Some(server), 1), Some(4));
            assert_eq!(step(&q, local, false, mode, true, &mut state), Some(server));
            assert_eq!(state.slot, Some(4));
            assert_eq!(step(&q, server, true, mode, false, &mut state), Some(local));
            assert_eq!(state.slot, Some(3));
        }
    }

    #[test]
    fn mixed_shuffle_deduplicates_by_source_and_id() {
        let q = [
            Server(0),
            Local(0),
            Server(0),
            Local(0),
            Server(1),
            Local(1),
        ];
        let mut state = Shuffle {
            slot: Some(2),
            ..Default::default()
        };
        let mut current = q[2];
        for _ in 0..16 {
            let mut seen = std::collections::HashSet::new();
            for _ in 0..4 {
                assert!(seen.insert(current));
                assert_eq!(q[state.slot.unwrap()], current);
                let next = step(&q, current, false, 2, true, &mut state).unwrap();
                assert_ne!(current, next);
                current = next;
            }
            assert!(q.iter().all(|id| seen.contains(id)));
        }
    }

    #[test]
    fn locate_requested_occurrence_or_first_available() {
        let q = [4, 7, 4, 9, 4];
        for (n, i) in [(0, 0), (1, 2), (2, 4), (3, 0), (usize::MAX, 0)] {
            assert_eq!(locate(&q, Some(4), n), Some(i));
        }
        assert_eq!(locate(&q, Some(8), 0), None);
        assert_eq!(locate(&q, None, 0), None);
        assert_eq!(locate(&[], Some(4), 0), None);
    }

    #[test]
    fn sequential_and_loop_modes_use_the_selected_row() {
        let q = [4, 7, 4, 9];
        let mut state = Shuffle::default();
        let mut id = 4;
        for slot in [1, 2, 3] {
            id = step(&q, id, false, 3, true, &mut state).unwrap();
            assert_eq!((id, state.slot), (q[slot], Some(slot)));
        }
        assert_eq!(step(&q, 9, false, 3, true, &mut state), None);
        assert_eq!(state.slot, Some(3));
        assert_eq!(step(&q, 9, false, 0, true, &mut state), Some(4));
        assert_eq!(state.slot, Some(0));
        assert_eq!(step(&q, 4, true, 0, false, &mut state), Some(9));
        assert_eq!(step(&q, 9, true, 0, false, &mut state), Some(4));
        assert_eq!(state.slot, Some(2));
        assert_eq!(step(&q, 4, false, 1, true, &mut state), Some(4));
        assert_eq!(state.slot, Some(2));
        assert_eq!(step(&q, 4, false, 1, false, &mut state), Some(9));
        state.slot = locate(&q, Some(4), 1);
        assert_eq!(step(&q, 4, true, 3, false, &mut state), Some(7));
    }

    #[test]
    fn consecutive_copies_advance_and_invalid_slots_do_not_select_another_track() {
        let q = [3, 3, 6];
        let mut state = Shuffle::default();
        for stale in [2, usize::MAX] {
            state.slot = Some(stale);
            assert_eq!(step(&q, 3, false, 0, true, &mut state), Some(3));
            assert_eq!(state.slot, Some(1));
            assert_eq!(step(&q, 3, false, 0, true, &mut state), Some(6));
        }
        assert_eq!(step(&q, 42, true, 0, false, &mut state), Some(6));
        assert_eq!(state.slot, Some(2));
        assert_eq!(step(&[], 6, false, 0, true, &mut state), None);
        assert!(state.slot.is_none());
        state.slot = Some(1);
        state.clear();
        assert!(state.slot.is_none());
    }

    #[test]
    fn shuffle_deduplicates_only_the_round_and_back_restores_the_exact_row() {
        let q = [4, 7, 4, 9, 9, 7, 8];
        let mut state = Shuffle {
            slot: Some(2),
            ..Default::default()
        };
        let first = step(&q, 4, false, 2, true, &mut state).unwrap();
        assert_eq!(step(&q, first, true, 2, false, &mut state), Some(4));
        assert_eq!(state.slot, Some(2));
        assert_eq!(step(&q, 4, false, 2, false, &mut state), Some(first));
        let mut current = first;
        let mut seen = std::collections::HashSet::from([4]);
        for n in 1..400 {
            if n % 4 == 0 {
                assert_eq!(seen.len(), 4);
                seen.clear();
            }
            assert!(seen.insert(current));
            assert_eq!(q[state.slot.unwrap()], current);
            let next = step(&q, current, false, 2, true, &mut state).unwrap();
            assert_ne!(current, next);
            current = next;
        }
        state.clear();
        state.slot = Some(1);
        assert_eq!(step(&[4, 4], 4, false, 2, true, &mut state), Some(4));
        assert_eq!(state.slot, Some(1));
    }

    #[test]
    fn manual_next_prefers_the_occurrence_after_the_playhead() {
        let q = [7, 4, 7, 9];
        for mode in 0..=3 {
            let mut state = Shuffle {
                slot: Some(1),
                ..Default::default()
            };
            state.enqueue(7);
            assert_eq!(step(&q, 4, false, mode, true, &mut state), Some(7));
            assert_eq!(state.slot, Some(2));
            assert!(state.next.is_none());
            assert_eq!(step(&q, 7, false, mode, false, &mut state), Some(9));
            assert_eq!(state.slot, Some(3));
        }
    }

    #[test]
    fn playback_modes() {
        let q = &[4, 7, 9];
        let mut b = super::Shuffle::default();
        assert_eq!(step(&[], 4, false, 0, true, &mut b), None);
        assert_eq!(step(q, 99, false, 0, true, &mut b), Some(4));
        assert_eq!(step(q, 4, true, 0, false, &mut b), Some(9));
        assert_eq!(step(q, 9, false, 0, true, &mut b), Some(4));
        assert_eq!(step(q, 7, false, 1, true, &mut b), Some(7));
        assert_eq!(step(q, 7, false, 1, false, &mut b), Some(9));
        assert_eq!(step(q, 9, false, 3, true, &mut b), None);
        assert_eq!(step(q, 9, false, 3, false, &mut b), Some(4));
    }

    #[test]
    fn shuffle_history() {
        let q = &[4, 7, 9];
        let mut b = super::Shuffle::default();
        let n = step(q, 4, false, 2, true, &mut b).unwrap();
        assert_ne!(n, 4);
        assert!(q.contains(&n));
        b.back.extend([
            super::Entry { id: 99, slot: 99 },
            super::Entry { id: n, slot: 0 },
        ]);
        assert_eq!(step(q, n, true, 2, false, &mut b), Some(4));
        assert!(b.back.is_empty());
        assert_eq!(step(q, 4, false, 2, false, &mut b), Some(n));
        assert_eq!(step(&[7], 7, false, 2, true, &mut b), Some(7));
    }

    #[test]
    fn no_repeats_within_round_and_history_stays_bounded() {
        let q = [0, 1, 2, 3, 4];
        let mut b = super::Shuffle::default();
        let mut current = 0;
        let mut seen = std::collections::HashSet::new();
        for i in 0..1000 {
            if i % 5 == 0 {
                seen.clear()
            }
            assert!(seen.insert(current));
            let next = step(&q, current, false, 2, true, &mut b).unwrap();
            assert_ne!(current, next);
            current = next;
        }
        assert!(b.back.len() <= 512);
    }
    #[test]
    fn explicit_next_wins_once_in_every_mode() {
        for mode in 0..=3 {
            let mut b = super::Shuffle::default();
            b.enqueue(7);
            assert_eq!(step(&[2, 3, 7], 2, false, mode, true, &mut b), Some(7));
            assert!(b.next.is_none());
        }
    }
}

#[test]
fn moving_a_track_keeps_its_other_slots_and_the_active_occurrence() {
    let mut state: Shuffle = Default::default();
    let mut queue = vec![4, 8, 4, 7, 8, 6];
    state.slot = Some(2);
    play_next(&mut queue, Some(4), 8, &mut state);
    assert_eq!(queue, [4, 8, 4, 8, 7, 6]);
    assert_eq!(step(&queue, 4, false, 1, true, &mut state), Some(8));
    assert_eq!(state.slot, Some(3));
    play_next(&mut queue, Some(8), 4, &mut state);
    assert_eq!(queue, [4, 8, 8, 4, 7, 6]);
    assert_eq!(state.slot, Some(2));
    assert_eq!(step(&queue, 8, false, 0, true, &mut state), Some(4));
    assert_eq!(state.slot, Some(3));
}
