//! The order in which pictures are encoded, and which of them the later ones can
//! refer to. Specification: docs/encode-spec.md, §4.1.
//!
//! Pictures come in groups. The last one of a group is encoded first, predicted from
//! what is there. Then the one in the middle, predicted from both sides, then the ones
//! in the middle of both halves, and so on. A picture that others are predicted from is
//! encoded finer than those.

use crate::h264::SliceKind;

/// How many times a group is halved at most.
pub const MOST_HALVES: usize = 4;

/// A B picture is encoded no coarser than this because of its depth. Beyond it, small letters
/// fade away (measured).
const COARSEST: i32 = 46;

/// The part that a picture has in its group.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Role {
    pub kind: SliceKind,
    /// Whether other pictures are predicted from it.
    pub is_reference: bool,
    /// How many times the group was halved to get to it.
    pub depth: usize,
}

impl Role {
    pub const KEY: Role = Role { kind: SliceKind::I, is_reference: true, depth: 0 };

    /// The quantisation parameter, if P pictures have `qp`.
    pub fn qp(self, qp: u8) -> i32 {
        let qp = qp as i32;
        match self.kind {
            SliceKind::I => (qp - 4).max(0),
            SliceKind::P => qp,
            SliceKind::B => (qp + [0, 2, 3, 5, 6][self.depth]).min(COARSEST.max(qp)),
        }
    }

    /// How many pictures of each list it can refer to at most: of those in front of it,
    /// and of those behind it.
    fn reach(self) -> [usize; 2] {
        match self.kind {
            SliceKind::I => [0, 0],
            SliceKind::P => [3, 0],
            SliceKind::B => [2, 1],
        }
    }
}

/// How often a group can be halved if a decoder keeps `held` pictures: one for the start of
/// the group, one for its end, and one for each middle that has pictures beside it.
pub fn halves(held: usize) -> usize {
    MOST_HALVES.min(held - 1)
}

/// The order for a group of `count` pictures, numbered from 1, behind a picture that is
/// there. A group of 2^n pictures is halved n times.
pub fn group(count: usize) -> Vec<(usize, Role)> {
    fn between(from: usize, to: usize, depth: usize, all: &mut Vec<(usize, Role)>) {
        if to - from > 1 {
            let middle = (from + to) / 2;
            all.push((middle, Role { kind: SliceKind::B, is_reference: to - from > 2, depth }));
            between(from, middle, depth + 1, all);
            between(middle, to, depth + 1, all);
        }
    }
    let mut all = Vec::with_capacity(count);
    if count > 0 {
        all.push((count, Role { kind: SliceKind::P, is_reference: true, depth: 0 }));
        between(0, count, 1, &mut all);
    }
    all
}

/// A picture that later ones can refer to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Held {
    /// How many reference pictures were encoded before it since the key frame.
    pub count: u32,
    /// Its place among the pictures as they are shown.
    pub number: u32,
}

/// The pictures that the decoder keeps for later ones.
pub struct Buffer {
    most: usize,
    held: Vec<Held>,
}

impl Buffer {
    pub fn new(most: usize) -> Buffer {
        Buffer { most, held: Vec::new() }
    }

    /// A key frame: nothing refers to anything before it.
    pub fn clear(&mut self) {
        self.held.clear();
    }

    /// The number of the picture that is shown first.
    pub fn oldest(&self) -> Option<u32> {
        self.held.iter().map(|held| held.number).min()
    }

    /// The lists for a picture: the ones in front of it and the ones behind it, the
    /// nearest first.
    pub fn lists(&self, number: u32, role: Role) -> [Vec<Held>; 2] {
        let (mut front, mut behind): (Vec<Held>, Vec<Held>) = self.held.iter().partition(|held| held.number < number);
        front.sort_unstable_by_key(|held| std::cmp::Reverse(held.number));
        behind.sort_unstable_by_key(|held| held.number);
        let [most_front, most_behind] = role.reach();
        front.truncate(most_front);
        behind.truncate(most_behind);
        [front, behind]
    }

    /// Whether a P picture gets the list `front` without saying so: a decoder begins with
    /// the one that was encoded last.
    pub fn is_usual(&self, front: &[Held]) -> bool {
        let mut usual: Vec<u32> = self.held.iter().map(|held| held.count).collect();
        usual.sort_unstable_by(|a, b| b.cmp(a));
        front.iter().zip(usual).all(|(held, count)| held.count == count)
    }

    /// Keeps a picture. If that is one too many, the one that is shown first leaves: every
    /// picture that comes is shown behind it. The result says which one, if a decoder would
    /// let go of another one, that is of the one encoded first.
    pub fn keep(&mut self, new: Held) -> Option<Held> {
        let mut leaves = None;
        if self.held.len() == self.most {
            let first = |key: fn(&Held) -> u32| (0..self.held.len()).min_by_key(|&i| key(&self.held[i]));
            let (shown, encoded) = (first(|held| held.number), first(|held| held.count));
            if let Some(at) = shown {
                let held = self.held.remove(at);
                leaves = (shown != encoded).then_some(held);
            }
        }
        self.held.push(new);
        leaves
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// For every size of a group and of the buffer that belong together: each picture comes
    /// once, a B picture has a picture on each side, and these are the nearest ones that have
    /// been encoded.
    #[test]
    fn every_picture_has_its_neighbours() {
        for held in 1..=8 {
            for count in 0..=1 << halves(held) {
                let mut buffer = Buffer::new(held);
                buffer.keep(Held { count: 0, number: 0 });
                let (mut done, mut references) = (vec![0u32], 1);
                // Three groups, so that pictures have to leave.
                for start in [0, count as u32, 2 * count as u32] {
                    for (place, role) in group(count) {
                        let number = start + place as u32;
                        let [front, behind] = buffer.lists(number, role).map(|list| list.iter().map(|held| held.number).collect::<Vec<_>>());
                        assert_eq!(front.first(), done.iter().filter(|&&other| other < number).max(), "{held}, {count}: {number}");
                        assert!(front.is_sorted_by(|a, b| a > b) && behind.is_sorted());
                        let next = done.iter().filter(|&&other| other > number).min();
                        assert_eq!((role.kind == SliceKind::B, behind.first()), (next.is_some(), next), "{held}, {count}: {number}");
                        assert!(role.depth <= halves(held) && (role.depth > 0) == (role.kind == SliceKind::B));
                        if role.is_reference {
                            buffer.keep(Held { count: references, number });
                            references += 1;
                            assert!(buffer.held.len() <= held);
                        }
                        done.push(number);
                    }
                }
                done.sort_unstable();
                assert!(done.into_iter().eq(0..=3 * count as u32), "{held}, {count}");
            }
        }
    }

    /// A decoder that has no more room than the stream states, and shows a picture only
    /// when it needs the room (§C.4.5.3), shows all of them in the right order. It has as many
    /// pictures as `max_num_reorder_frames` at most that come before one that is shown earlier.
    #[test]
    fn a_decoder_has_room_for_the_groups() {
        struct Kept {
            number: u32,
            is_waiting: bool,
            is_reference: bool,
        }
        for held in 1..=5 {
            let longest = 1 << halves(held);
            for seed in 0..200usize {
                let mut buffer = Buffer::new(held);
                let (mut kept, mut shown): (Vec<Kept>, Vec<u32>) = (Vec::new(), Vec::new());
                let (mut start, mut references) = (0, 0);
                for n in 0..12 {
                    // Groups of all lengths, and now and then a key frame.
                    let count = (seed * 7 + n * (seed % 11 + 1)) % (longest + 1);
                    let order = if (seed + n) % 5 == 0 { vec![(1, Role::KEY)] } else { group(count) };
                    let size = order.len() as u32;
                    for (place, role) in order {
                        let new = Held { count: references, number: start + place as u32 };
                        if role.kind == SliceKind::I {
                            buffer.clear();
                        }
                        if role.is_reference {
                            buffer.keep(new);
                            references += 1;
                        }
                        kept.iter_mut().for_each(|old| old.is_reference = buffer.held.iter().any(|held| held.number == old.number));
                        // Everything in front of a key frame is shown before it.
                        while role.kind == SliceKind::I && kept.iter().any(|old| old.is_waiting) {
                            show(&mut kept, &mut shown);
                        }
                        kept.retain(|old| old.is_waiting || old.is_reference);
                        let mut is_shown_at_once = false;
                        while kept.len() == held && !is_shown_at_once {
                            is_shown_at_once = !role.is_reference && kept.iter().all(|old| !old.is_waiting || old.number > new.number);
                            if !is_shown_at_once {
                                assert!(kept.iter().any(|old| old.is_waiting), "no room: {held}, {seed}, {n}");
                                show(&mut kept, &mut shown);
                                kept.retain(|old| old.is_waiting || old.is_reference);
                            }
                        }
                        let ahead = kept.iter().filter(|old| old.is_waiting && old.number > new.number).count();
                        assert!(ahead <= halves(held));
                        match is_shown_at_once {
                            true => shown.push(new.number),
                            false => kept.push(Kept { number: new.number, is_waiting: true, is_reference: role.is_reference }),
                        }
                    }
                    start += size;
                }
                while kept.iter().any(|old| old.is_waiting) {
                    show(&mut kept, &mut shown);
                }
                assert!(shown.into_iter().eq(1..=start), "{held}, {seed}");
            }
        }

        fn show(kept: &mut [Kept], shown: &mut Vec<u32>) {
            if let Some(first) = kept.iter_mut().filter(|old| old.is_waiting).min_by_key(|old| old.number) {
                first.is_waiting = false;
                shown.push(first.number);
            }
        }
    }

    /// What nothing refers to is encoded last between its neighbours, and with the largest step.
    #[test]
    fn a_picture_is_finer_than_those_predicted_from_it() {
        let order = group(16);
        for (at, &(place, role)) in order.iter().enumerate() {
            let is_beside = |other: &&(usize, Role)| other.0.abs_diff(place) == 1;
            assert_eq!(role.is_reference, order[at + 1..].iter().any(|other| is_beside(&other)), "{place}");
            assert!(order[at + 1..].iter().filter(is_beside).all(|other| other.1.qp(26) > role.qp(26)));
        }
        assert!(Role::KEY.qp(26) < order[0].1.qp(26));
        assert_eq!((Role::KEY.qp(2), order[15].1.qp(38), order[15].1.qp(43), order[15].1.qp(50)), (0, 44, 46, 50));
    }
}
