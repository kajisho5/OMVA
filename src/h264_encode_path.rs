//! Where things are in another picture, however far away it is in time.
//! Specification: docs/encode-spec.md, §7.
//!
//! The search for motion starts from the vectors of other blocks and goes on from there, so
//! it misses what moved far without a neighbour that knows. Here, small copies of the
//! pictures show how each part moves from one picture to the next one. These steps
//! together lead to a picture further away, and a look around there corrects the sum.

use std::sync::{Arc, OnceLock};

/// How many samples become one, in each direction.
const SCALE: usize = 4;

/// The width and height of a part, in samples of the small copy.
const PART: usize = 8;

/// The units in one sample of the small copy.
const UNITS: i32 = 16;

/// How far a step is looked for, in samples of the small copy.
const REACH: i32 = 7;

/// What a vector costs for each sample that it differs from the one beside it.
const SMOOTH: i32 = 4;

/// A part that differs this little from a place, by one for each sample, is taken to be there.
const QUIET: i32 = (PART * PART) as i32;

/// How many places are looked at at once.
const LANES: usize = 16;

/// How many samples are added up in 16 bits.
const RUN: usize = 128;

type Part = [[u8; PART]; PART];

/// A small copy of a picture.
pub struct Small {
    width: usize,
    height: usize,
    samples: Vec<u8>,
    /// For each part, how it got here from the picture before.
    steps: OnceLock<Vec<[i32; 2]>>,
}

impl Small {
    /// What is left over at the right and at the bottom does not count.
    pub fn new(luma: &[u8], width: usize) -> Small {
        let small = [width / SCALE, luma.len() / width / SCALE];
        let mut samples = Vec::with_capacity(small[0] * small[1]);
        let mut sums = vec![0u16; small[0]];
        for rows in luma.chunks_exact(width * SCALE) {
            sums.fill(0);
            for row in rows.chunks_exact(width) {
                for (sum, part) in sums.iter_mut().zip(row.as_chunks::<SCALE>().0) {
                    *sum += part.iter().map(|&sample| sample as u16).sum::<u16>();
                }
            }
            samples.extend(sums.iter().map(|sum| ((sum + 8) >> 4) as u8));
        }
        Small { width: small[0], height: small[1], samples, steps: OnceLock::new() }
    }

    /// How much a picture differs from another one at the same places, as the mean for one
    /// sample in 1 / 256.
    pub fn change(&self, other: &Small) -> u32 {
        let rows = self.samples.chunks(RUN).zip(other.samples.chunks(RUN));
        let sum: u64 = rows.map(|(a, b)| a.iter().zip(b).map(|(a, b)| a.abs_diff(*b) as u16).sum::<u16>() as u64).sum();
        (256 * sum / self.samples.len().max(1) as u64) as u32
    }

    /// Whether two thirds of what is in a picture cannot be predicted from the one before,
    /// even if things moved or became brighter. What is in a part is how far its samples are
    /// from their mean.
    pub fn is_new_beside(&self, before: &Small) -> bool {
        if self.is_too_small() {
            return false;
        }
        let steps = self.steps(before);
        let [columns, rows] = self.parts();
        let places = (0..rows).flat_map(|row| (0..columns).map(move |column| self.place(column, row)));
        let (mut all, mut new) = (0, 0);
        for (at, step) in places.zip(steps) {
            let part = self.part(at);
            let mean = |part: &Part| part.as_flattened().iter().map(|&sample| sample as i32).sum::<i32>() / (PART * PART) as i32;
            let (light, flat) = (mean(&part), [[0; PART]; PART]);
            let left = |other: &Part, more: i32| -> u64 {
                let samples = part.as_flattened().iter().zip(other.as_flattened());
                samples.map(|(&a, &b)| (a as i32 - b as i32 - more).unsigned_abs() as u64).sum()
            };
            let own = left(&flat, light);
            let most = [self.width - PART, self.height - PART];
            let from = std::array::from_fn(|k| (at[k] + (step[k] + UNITS / 2).div_euclid(UNITS)).clamp(0, most[k] as i32));
            all += own;
            let from = before.part(from);
            // A light that is switched on can mislead the search for motion.
            let same = before.part(at);
            new += own.min(left(&from, light - mean(&from))).min(left(&same, light - mean(&same)));
        }
        all >= self.samples.len() as u64 && 3 * new >= 2 * all
    }

    /// Whether the mean of two pictures comes clearly closer to this one if the second one counts
    /// `weight` of 64 parts, and not half.
    pub fn is_weighted_mean(&self, others: [&Small; 2], weight: i32) -> bool {
        let [a, b] = others.map(|other| other.samples.chunks(RUN));
        let (mut plain, mut weighted) = (0, 0);
        for (own, (a, b)) in self.samples.chunks(RUN).zip(a.zip(b)) {
            let (mut sums, weight) = ([0u32; 2], weight as i16);
            for (&own, (&a, &b)) in own.iter().zip(a.iter().zip(b)) {
                let [own, a, b] = [own, a, b].map(|sample| sample as i16);
                sums[0] += (2 * own - a - b).unsigned_abs() as u32;
                // The same as 64 * own - (64 - weight) * a - weight * b, over 32.
                sums[1] += (2 * (own - a) as i32 * 32 - weight as i32 * (b - a) as i32).unsigned_abs();
            }
            plain += sums[0] as u64;
            weighted += sums[1] as u64;
        }
        8 * weighted < 7 * 32 * plain
    }

    fn is_too_small(&self) -> bool {
        self.width < PART || self.height < PART
    }

    /// How many parts there are in a row, and how many rows.
    fn parts(&self) -> [usize; 2] {
        [self.width.div_ceil(PART), self.height.div_ceil(PART)]
    }

    /// Where the part with this number begins. The last ones overlap their neighbours.
    fn place(&self, column: usize, row: usize) -> [i32; 2] {
        [(column * PART).min(self.width - PART) as i32, (row * PART).min(self.height - PART) as i32]
    }

    fn part(&self, [x, y]: [i32; 2]) -> Part {
        let at = y as usize * self.width + x as usize;
        let rows = &self.samples[at..at + (PART - 1) * self.width + PART];
        std::array::from_fn(|y| std::array::from_fn(|x| rows[y * self.width + x]))
    }

    /// The step of the part that has `place` in it.
    fn step(&self, steps: &[[i32; 2]], place: [i32; 2]) -> [i32; 2] {
        let column = (place[0].max(0) as usize / PART).min(self.parts()[0] - 1);
        let row = (place[1].max(0) as usize / PART).min(self.parts()[1] - 1);
        steps[row * self.parts()[0] + column]
    }

    /// The best place for a part that lies at `at`, up to `reach` away from `centre`. A place
    /// costs `smooth` for each sample that it is away from `expected`. The result is a vector in
    /// units.
    fn look(&self, part: &Part, at: [i32; 2], centre: [i32; 2], reach: i32, expected: [i32; 2], smooth: i32) -> [i32; 2] {
        let most = [(self.width - PART) as i32, (self.height - PART) as i32];
        let left = |x: i32, y: i32| {
            let place = [at[0] + x, at[1] + y];
            let is_within = (0..2).all(|k| (0..=most[k]).contains(&place[k]));
            is_within.then(|| distance(part, &self.part(place)))
        };
        if left(centre[0], centre[1]).is_some_and(|left| left <= QUIET) {
            return centre.map(|v| UNITS * v);
        }
        let [across, down] = [0, 1].map(|k| (at[k] + centre[k] - reach).max(0)..=(at[k] + centre[k] + reach).min(most[k]));
        let mut best = (i32::MAX, centre);
        for y in down {
            let mut x = *across.start();
            while x <= *across.end() {
                // The last ones may be looked at twice.
                let first = x.min((self.width.saturating_sub(PART + LANES - 1)) as i32);
                let found = self.distances(part, first, y);
                for (x, left) in (first..).zip(found).filter(|(x, _)| across.contains(x)) {
                    let mv = [x - at[0], y - at[1]];
                    let away = (UNITS * mv[0] - expected[0]).abs() + (UNITS * mv[1] - expected[1]).abs();
                    let cost = left as i32 + smooth * away / UNITS;
                    if cost < best.0 {
                        best = (cost, mv);
                    }
                }
                x = first + LANES as i32;
            }
        }
        let [x, y] = best.1;
        let Some(here) = left(x, y) else { return [UNITS * x, UNITS * y] };
        // The lowest point of the parabola through the three places in a line.
        let between = |before: Option<i32>, after: Option<i32>| match (before, after) {
            (Some(before), Some(after)) if before.min(after) >= here && before + after > 2 * here => {
                UNITS * (before - after) / (2 * (before + after - 2 * here))
            }
            _ => 0,
        };
        [UNITS * x + between(left(x - 1, y), left(x + 1, y)), UNITS * y + between(left(x, y - 1), left(x, y + 1))]
    }

    /// How far a part is from what is at (x, y), and at the places to the right of it. Places
    /// that reach out of the picture do not count.
    #[inline(never)]
    fn distances(&self, part: &Part, x: i32, y: i32) -> [u16; LANES] {
        let mut sums = [0u16; LANES];
        for (number, row) in part.iter().enumerate() {
            let at = (y as usize + number) * self.width + x as usize;
            let end = (number + y as usize + 1) * self.width;
            let beside = match self.samples[at..end].first_chunk::<{ PART + LANES - 1 }>() {
                Some(beside) => *beside,
                None => {
                    let mut beside = [255; PART + LANES - 1];
                    beside[..end - at].copy_from_slice(&self.samples[at..end]);
                    beside
                }
            };
            for (&sample, others) in row.iter().zip(beside.windows(LANES)) {
                for (sum, other) in sums.iter_mut().zip(others) {
                    *sum = sum.wrapping_add(sample.abs_diff(*other) as u16);
                }
            }
        }
        sums
    }

    /// How each part got here from `before`.
    fn steps(&self, before: &Small) -> &[[i32; 2]] {
        self.steps.get_or_init(|| {
            let [columns, rows] = self.parts();
            let mut steps: Vec<[i32; 2]> = Vec::with_capacity(columns * rows);
            for row in 0..rows {
                for column in 0..columns {
                    let at = self.place(column, row);
                    let expected = match (column, row) {
                        (0, 0) => [0; 2],
                        (0, _) => steps[steps.len() - columns],
                        _ => steps[steps.len() - 1],
                    };
                    steps.push(before.look(&self.part(at), at, [0; 2], REACH, expected, SMOOTH));
                }
            }
            steps
        })
    }
}

fn distance(a: &Part, b: &Part) -> i32 {
    a.as_flattened().iter().zip(b.as_flattened()).map(|(a, b)| a.abs_diff(*b) as u16).sum::<u16>() as i32
}

/// For each part of 32x32 samples of a picture, where it is in another one.
pub struct Path {
    columns: usize,
    vectors: Vec<[i16; 2]>,
}

impl Path {
    /// From the picture `from` of `pictures`, which follow each other, to the picture `to`.
    pub fn new(pictures: &[Arc<Small>], from: usize, to: usize) -> Path {
        let small = &pictures[from];
        if small.is_too_small() || from == to {
            return Path { columns: 1, vectors: vec![[0; 2]] };
        }
        let steps: Vec<&[[i32; 2]]> = match to < from {
            true => (to + 1..=from).rev().map(|n| pictures[n].steps(&pictures[n - 1])).collect(),
            false => (from + 1..=to).map(|n| pictures[n].steps(&pictures[n - 1])).collect(),
        };
        let direction = if to < from { 1 } else { -1 };
        let [columns, rows] = small.parts();
        let mut vectors = Vec::with_capacity(columns * rows);
        for row in 0..rows {
            for column in 0..columns {
                let at = small.place(column, row);
                let mut moved = [0i32; 2];
                for steps in &steps {
                    let place = std::array::from_fn(|k| at[k] + PART as i32 / 2 + (moved[k] + UNITS / 2).div_euclid(UNITS));
                    let step = small.step(steps, place);
                    moved = [moved[0] + direction * step[0], moved[1] + direction * step[1]];
                }
                let centre = moved.map(|v| (v + UNITS / 2).div_euclid(UNITS));
                let found = pictures[to].look(&small.part(at), at, centre, 2, moved, 1);
                // In quarters of a sample.
                vectors.push(found.map(|v| (v * 4 * SCALE as i32 / UNITS).clamp(-8191, 8191) as i16));
            }
        }
        Path { columns, vectors }
    }

    /// The vector for what is at this sample.
    pub fn at(&self, x: usize, y: usize) -> [i16; 2] {
        let (column, row) = (x / (SCALE * PART), y / (SCALE * PART));
        let column = column.min(self.columns - 1);
        let row = row.min(self.vectors.len() / self.columns - 1);
        self.vectors[row * self.columns + column]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A picture with a patch of 64x48 samples whose corner lies at `x` and 64.
    fn picture(x: i32) -> Arc<Small> {
        let (width, height) = (640, 192);
        let mut luma = vec![90u8; width * height];
        for row in 0..48 {
            for column in 0..64 {
                let at = x + column;
                if (0..width as i32).contains(&at) {
                    // Large shapes, and no two places alike.
                    luma[(64 + row) * width + at as usize] = (40 + (column / 8 * 37 + row as i32 / 8 * 59) % 170) as u8;
                }
            }
        }
        Arc::new(Small::new(&luma, width))
    }

    #[test]
    fn a_path_leads_to_where_things_are() {
        // 13 samples to the left from picture to picture.
        let pictures: Vec<Arc<Small>> = (0..25).map(|n| picture(500 - 13 * n)).collect();
        for (from, to) in [(24, 8), (24, 23), (8, 24), (12, 13), (20, 4)] {
            let path = Path::new(&pictures, from, to);
            let middle = 500 - 13 * from as i32 + 32;
            let [x, y] = path.at(middle as usize, 88).map(|v| v as i32);
            let moved = 4 * 13 * (from as i32 - to as i32);
            assert!((x - moved).abs() <= 8 && y.abs() <= 8, "{from} to {to}: ({x}, {y}) instead of ({moved}, 0)");
            // What does not move has no path.
            assert_eq!(path.at(16, 176), [0, 0]);
        }
    }

    #[test]
    fn the_places_in_a_row_are_those_one_by_one() {
        let mut state = 1u32;
        let mut random = || {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 24) as u8
        };
        let luma: Vec<u8> = (0..160 * 128).map(|_| random()).collect();
        let small = Small::new(&luma, 160);
        for (x, y) in [(0, 0), (11, 3), (20, 24), (32, 24)] {
            let part = small.part([7, 9]);
            for (number, left) in small.distances(&part, x, y).into_iter().enumerate() {
                let place = [x + number as i32, y];
                if place[0] as usize + PART <= small.width {
                    assert_eq!(left as i32, distance(&part, &small.part(place)), "{place:?}");
                }
            }
        }
    }

    #[test]
    fn a_picture_too_small_for_a_part_has_no_path() {
        let pictures = [0, 1].map(|n| Arc::new(Small::new(&[n; 16 * 48], 48)));
        assert_eq!(Path::new(&pictures, 1, 0).at(40, 8), [0, 0]);
    }
}
