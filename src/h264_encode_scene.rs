//! Where the pictures change in a way that the groups have to follow: cuts, and the
//! beginning and the end of cross-fades. Specification: docs/encode-spec.md, §4.1.
//!
//! The last picture of a group is encoded first, and the others are predicted from it. In the
//! middle of a cross-fade it shows two scenes at once, and is of little use for both.

use std::sync::Arc;

use super::path::Small;

/// How many pictures behind a picture have to be known to see what begins or ends with it.
pub const AHEAD: usize = 2;

/// A change is this many times as large as what is in front of it or behind it, at least.
const TIMES: u32 = 2;

/// So many changes in front of a cut count. In a movie that shows each picture two to four
/// times, one of them is the last one that is not zero. A flash of as many pictures begins
/// with a change that is as large as the one that ends it.
const BEFORE: usize = 4;

/// And this large at least, as the mean for one sample, in 1 / 256.
const LEAST: u32 = 64;

/// The last pictures, as far as they say something about the ones before.
#[derive(Default)]
pub struct Watch {
    /// The newest picture, and the two in front of it.
    last: [Option<Arc<Small>>; 3],
    /// How much each of the last pictures differs from the one in front of it, if there
    /// is one.
    changes: [Option<u32>; BEFORE + 2],
    /// The same beside the picture two places in front of it.
    across: [Option<u32>; BEFORE + 2],
}

impl Watch {
    /// The next picture, in the order in which they are shown.
    pub fn next(&mut self, small: &Arc<Small>) {
        for (changes, before) in [&mut self.changes, &mut self.across].into_iter().zip(&self.last) {
            changes.rotate_left(1);
            changes[BEFORE + 1] = before.as_ref().map(|before| small.change(before));
        }
        self.last.rotate_right(1);
        self.last[0] = Some(small.clone());
    }

    /// Whether the picture in front of the newest one begins a new scene: it differs much more
    /// from the one before than those around it do, and it cannot be predicted from it.
    pub fn is_cut(&self) -> bool {
        let ([before @ .., Some(here), Some(behind)], [_, Some(new), Some(old)]) = (self.changes, &self.last) else { return false };
        let around = before.into_iter().try_fold(behind, |most, change| Some(most.max(change?)));
        around.is_some_and(|around| here >= LEAST.max(TIMES * around)) && new.is_new_beside(old)
    }

    /// Whether a change that lasts begins or ends with the picture two places in front of the
    /// newest one. Of the four last pictures, either the first two stay and the others
    /// change, or the other way round. A flash changes two pictures as well, but after it
    /// everything is as before.
    pub fn is_end(&self) -> bool {
        let [.., Some(a), Some(b), Some(c), Some(d)] = self.changes else { return false };
        let is_change = |quiet: [u32; 2], loud: [u32; 2], across: Option<u32>| {
            loud[0].min(loud[1]) >= LEAST.max(TIMES * quiet[0].max(quiet[1])) && across >= Some(loud[0].max(loud[1]))
        };
        is_change([a, b], [c, d], self.across[BEFORE + 1]) || is_change([c, d], [a, b], self.across[BEFORE - 1])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE: (usize, usize) = (320, 192);

    /// A pattern that nowhere repeats itself, another one for each scene, moved to the left.
    fn scene(number: usize, moved: usize) -> Vec<u8> {
        let (width, height) = SIZE;
        let shade = |x: usize, y: usize| ((x * x * 7 + x * y * 13 + y * y * 3) * (2 * number + 5) % 199 + 20) as u8;
        (0..width * height).map(|at| shade((at % width + moved) / 12, at / width / 12)).collect()
    }

    fn mixed(a: &[u8], b: &[u8], part: usize, of: usize) -> Vec<u8> {
        a.iter().zip(b).map(|(&a, &b)| ((a as usize * (of - part) + b as usize * part) / of) as u8).collect()
    }

    /// The numbers of the cuts, and those of the pictures with which a change begins or ends.
    fn seen(pictures: impl Iterator<Item = Vec<u8>>) -> (Vec<usize>, Vec<usize>) {
        let mut watch = Watch::default();
        let (mut cuts, mut ends) = (Vec::new(), Vec::new());
        for (number, picture) in pictures.enumerate() {
            watch.next(&Arc::new(Small::new(&picture, SIZE.0)));
            if watch.is_cut() {
                cuts.push(number - 1);
            }
            if watch.is_end() {
                ends.push(number - AHEAD);
            }
        }
        (cuts, ends)
    }

    #[test]
    fn a_cut_is_the_first_picture_of_a_scene() {
        assert_eq!(seen((0..20).map(|n| scene(n / 7, 0))), (vec![7, 14], vec![]));
        // While everything moves too.
        assert_eq!(seen((0..20).map(|n| scene(n / 7, 2 * n))), (vec![7, 14], vec![]));
    }

    #[test]
    fn a_cross_fade_begins_and_ends() {
        let (a, b) = (scene(0, 0), scene(1, 0));
        // Picture 5 is the last one of the first scene, and picture 14 the first one of the other.
        let fade = (0..25usize).map(|n| mixed(&a, &b, n.clamp(5, 14) - 5, 9));
        assert_eq!(seen(fade), (vec![], vec![5, 14]));
        let (black, a) = (vec![16; a.len()], scene(3, 0));
        let fade = (0..25usize).map(|n| mixed(&black, &a, n.clamp(3, 18) - 3, 15));
        assert_eq!(seen(fade), (vec![], vec![3, 18]));
    }

    /// Steady motion, a single jerk, pictures that are shown twice, a flash, something small that appears, and
    /// noise are neither.
    #[test]
    fn other_changes_are_left_alone() {
        let nothing = (vec![], vec![]);
        assert_eq!(seen((0..30).map(|n| scene(0, 3 * n))), nothing);
        assert_eq!(seen((0..20).map(|n| scene(0, if n < 9 { 0 } else { 24 }))), nothing);
        assert_eq!(seen((0..30).map(|n| scene(0, 5 * (n / 2)))), nothing);
        assert_eq!(seen((0..30).map(|n| scene(0, 5 * (n - n / 5)))), nothing);
        // Each picture two, three or four times, or three and two times, with large steps.
        let step = |n: usize| scene(2, 40 * n);
        assert_eq!(seen((0..30).map(|n| step(n / 2))), nothing);
        assert_eq!(seen((0..30).map(|n| step(n / 3))), nothing);
        assert_eq!(seen((0..30).map(|n| step(n / 4))), nothing);
        assert_eq!(seen((0..30).map(|n| step(2 * n / 5))), nothing);
        for length in 1..=4 {
            let brighter = |picture: Vec<u8>| picture.into_iter().map(|sample| sample.saturating_add(90)).collect();
            assert_eq!(seen((0..20).map(|n| if (9..9 + length).contains(&n) { brighter(scene(0, 0)) } else { scene(0, 0) })), nothing);
            // Another scene for a moment begins with a key frame, but the first one is no new one.
            let between = seen((0..20).map(|n| scene(if (9..9 + length).contains(&n) { 3 } else { 0 }, 0)));
            assert_eq!(between, (if length > 1 { vec![9] } else { vec![] }, vec![]));
        }
        // A light is switched on.
        let lit = |picture: Vec<u8>, light: u8| picture.into_iter().map(|sample| sample / 2 + light).collect();
        assert_eq!(seen((0..20).map(|n| lit(scene(0, 0), if n < 9 { 10 } else { 90 }))), nothing);
        let appears = |n: usize| {
            let mut picture = scene(0, 0);
            picture.chunks_mut(SIZE.0).skip(40).take(60).for_each(|row| row[60..160].fill(if n < 9 { 30 } else { 220 }));
            picture
        };
        assert_eq!(seen((0..20).map(appears)), nothing);
        let mut random = crate::test_files::Random(3);
        let mut noise = |_| scene(0, 0).into_iter().map(|sample| sample + random.below(12) as u8).collect();
        assert_eq!(seen((0..20).map(&mut noise).collect::<Vec<Vec<u8>>>().into_iter()), nothing);
    }
}
