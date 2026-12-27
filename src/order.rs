use std::collections::VecDeque;
#[derive(Default)]
pub struct Shuffle {
    back: VecDeque<usize>,
    remaining: Vec<usize>,
    next: Option<usize>,
}
impl Shuffle {
    pub fn clear(&mut self) {
        *self = Self::default();
    }
    pub fn enqueue(&mut self, id: usize) {
        self.next = Some(id);
    }
    fn remember(&mut self, id: usize) {
        const MAX_HISTORY: usize = 512;
        if self.back.len() == MAX_HISTORY {
            self.back.pop_front();
        }
        self.back.push_back(id);
    }
}
pub fn step(
    order: &[usize],
    current: usize,
    prev: bool,
    mode: u8,
    natural: bool,
    state: &mut Shuffle,
) -> Option<usize> {
    let edge = if prev {
        *order.last()?
    } else {
        *order.first()?
    };
    let Some(i) = order.iter().position(|&id| id == current) else {
        return Some(edge);
    };

    if !prev
        && let Some(id) = state
            .next
            .take()
            .filter(|&id| id != current && order.contains(&id))
    {
        if mode == 2 {
            state.remember(current);
            state.remaining.retain(|&x| x != id);
        }
        return Some(id);
    }
    if mode == 1 && natural {
        return Some(current);
    }
    if mode == 2 {
        if prev {
            while let Some(id) = state.back.pop_back() {
                if id != current && order.contains(&id) {
                    state.remaining.retain(|&x| x != id && x != current);
                    state.remaining.push(current);
                    return Some(id);
                }
            }
            return Some(current);
        }
        if order.len() < 2 {
            return Some(current);
        }
        if state.remaining.is_empty() {
            state.remaining.extend(order.iter().copied());
            if state.back.is_empty() {
                state.remaining.retain(|id| *id != current);
            }
            fastrand::shuffle(&mut state.remaining);
            if state.remaining.last() == Some(&current) && state.remaining.len() > 1 {
                let last = state.remaining.len() - 1;
                state.remaining.swap(0, last);
            }
        }
        while let Some(id) = state.remaining.pop() {
            if id != current && order.contains(&id) {
                state.remember(current);
                return Some(id);
            }
        }
        return Some(current);
    }

    let next = if prev {
        i.checked_sub(1).and_then(|j| order.get(j))
    } else {
        order.get(i + 1)
    };

    match next {
        Some(&id) => Some(id),
        None if mode == 3 && natural => None,
        None => Some(edge),
    }
}

#[cfg(test)]
mod tests {
    use super::step;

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
        b.back.extend([99, n]);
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
