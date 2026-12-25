//! How much of each sample shapes cover. Convert specification §6.8.

/// A place in samples, x to the right and y downwards.
pub type Place = (f64, f64);

/// Each line of samples is cut so many times.
const CUTS: usize = 16;

/// The units of a sample along a cut.
const UNITS: u32 = 256;

/// What a sample has if it is covered completely.
pub const FULL: u16 = 256;

/// To which group a shape belongs. Within each of them, what the outlines wind around
/// is inside. So shapes of different groups never cancel each other out.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Group {
    /// The outlines of glyphs, which can run in both directions.
    Glyphs,
    /// What makes letters wider, and lines below them. All run in the same direction.
    Strokes,
    /// What lies around the letters. All run in the same direction.
    Border,
}

/// Shapes on a field of samples.
pub struct Raster {
    width: usize,
    height: usize,
    /// The sides of the shapes, each from its upper to its lower end.
    sides: Vec<(Place, Place)>,
    /// For each side, the group and in the lowest bit whether the outline runs upwards.
    marks: Vec<u32>,
}

/// How much of each sample is covered, from 0 to [`FULL`], line by line.
pub struct Cover {
    /// By letters.
    pub letters: Vec<u16>,
    /// By letters or what lies around them.
    pub all: Vec<u16>,
}

impl Raster {
    pub fn new(width: usize, height: usize) -> Raster {
        // A crossing has 29 bits for its place.
        assert!(width < 1 << 21, "a field with lines of {width} samples");
        Raster { width, height, sides: Vec::new(), marks: Vec::new() }
    }

    /// Add a closed outline.
    pub fn add(&mut self, outline: &[Place], group: Group) {
        let Some(&last) = outline.last() else { return };
        let mut from = last;
        for &to in outline {
            let (top, bottom, is_upwards) = if from.1 <= to.1 { (from, to, 0) } else { (to, from, 1) };
            // Sides that no cut meets do not count.
            if top.1 < bottom.1 && bottom.1 > 0.0 && top.1 < self.height as f64 {
                self.sides.push((top, bottom));
                self.marks.push((group as u32) << 1 | is_upwards);
            }
            from = to;
        }
    }

    /// Where the sides cross the cuts, cut by cut, and where each cut begins in the list.
    /// A crossing is one number: the place in units, the group, and the direction.
    fn crossings(&self) -> (Vec<u32>, Vec<i32>) {
        let count = self.height * CUTS;
        // The cuts lie in the middles of their stripes.
        let number = |y: f64| (y * CUTS as f64 - 0.5).ceil().clamp(0.0, count as f64) as usize;
        let ranges: Vec<_> = self.sides.iter().map(|(top, bottom)| number(top.1)..number(bottom.1)).collect();
        // By how many crossings each cut has more than the one before, then how many it
        // has, then where it begins. All of that one place further on, because `next`
        // moves the beginning of a cut to its end, which is where the next one begins.
        let mut starts = vec![0; count + 2];
        for range in ranges.iter().filter(|range| !range.is_empty()) {
            starts[range.start + 2] += 1;
            if range.end < count {
                starts[range.end + 2] -= 1;
            }
        }
        for _ in 0..2 {
            let mut sum = 0;
            for start in &mut starts {
                sum += *start;
                *start = sum;
            }
        }

        let mut crossings = vec![0; starts[count + 1] as usize];
        let right = (self.width as u32 * UNITS) as f64;
        for ((&(top, bottom), mark), range) in self.sides.iter().zip(&self.marks).zip(ranges) {
            let slope = (bottom.0 - top.0) / (bottom.1 - top.1);
            for (cut, next) in range.clone().zip(&mut starts[range.start + 1..]) {
                let y = (cut as f64 + 0.5) / CUTS as f64;
                let x = (top.0 + (y - top.1) * slope) * UNITS as f64;
                crossings[*next as usize] = ((x + 0.5).clamp(0.0, right) as u32) << 3 | mark;
                *next += 1;
            }
        }
        (crossings, starts)
    }

    /// Calculate the cover.
    pub fn cover(&self) -> Cover {
        let size = self.width * self.height;
        let mut cover = Cover { letters: vec![0; size], all: vec![0; size] };
        let (mut crossings, starts) = self.crossings();
        // By how much more than the one before each sample is covered, in one line.
        let (mut letters, mut all) = (vec![0; self.width + 2], vec![0; self.width + 2]);
        for (line, starts) in starts[..self.height * CUTS + 1].windows(CUTS + 1).step_by(CUTS).enumerate() {
            if starts[0] == starts[CUTS] {
                continue;
            }
            for cut in starts.windows(2) {
                let cut = &mut crossings[cut[0] as usize..cut[1] as usize];
                // At the same place the order does not matter: nothing lies between.
                cut.sort_unstable();
                let (mut windings, mut was_letter, mut was_any) = ([0; 4], false, false);
                for &crossing in cut.iter() {
                    let x = crossing >> 3;
                    windings[(crossing >> 1 & 3) as usize] += 1 - 2 * (crossing & 1) as i32;
                    let is_letter = windings[Group::Glyphs as usize] != 0 || windings[Group::Strokes as usize] != 0;
                    let is_any = is_letter || windings[Group::Border as usize] != 0;
                    if is_letter != was_letter {
                        turn(&mut letters, x, is_letter);
                    }
                    if is_any != was_any {
                        turn(&mut all, x, is_any);
                    }
                    (was_letter, was_any) = (is_letter, is_any);
                }
            }
            let samples = line * self.width..(line + 1) * self.width;
            add_up(&mut letters, &mut cover.letters[samples.clone()]);
            add_up(&mut all, &mut cover.all[samples]);
        }
        cover
    }
}

/// From the place `x` on, a cut is inside, or no longer. The sample in which that lies
/// is covered in part, all behind it completely.
fn turn(differences: &mut [i32], x: u32, is_inside: bool) {
    let (sample, part) = ((x / UNITS) as usize, (x % UNITS) as i32);
    let sign = if is_inside { 1 } else { -1 };
    differences[sample] += sign * (UNITS as i32 - part);
    differences[sample + 1] += sign * part;
}

/// The samples of a line from the differences of all its cuts, which are 0 again then.
fn add_up(differences: &mut [i32], line: &mut [u16]) {
    let mut sum = 0;
    for (sample, difference) in line.iter_mut().zip(differences.iter_mut()) {
        sum += *difference;
        *sample = (sum / CUTS as i32) as u16;
        *difference = 0;
    }
    differences[line.len()..].fill(0);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_files::Random;

    /// How often an outline winds around a place: the sum of the angles, as signs of
    /// crossings of a ray to the right.
    fn winding(outline: &[Place], (x, y): Place) -> i32 {
        let next = outline.iter().cycle().skip(1);
        let crossing = |(a, b): (&Place, &Place)| {
            // On which side of the line from a to b the place lies.
            let side = (b.0 - a.0) * (y - a.1) - (x - a.0) * (b.1 - a.1);
            match (a.1 <= y, b.1 <= y) {
                (true, false) if side < 0.0 => -1,
                (false, true) if side > 0.0 => 1,
                _ => 0,
            }
        };
        outline.iter().zip(next).map(crossing).sum()
    }

    /// Outlines that cross themselves and each other, and lie partly outside.
    #[test]
    fn the_cover_is_the_part_of_the_sample_that_is_inside() {
        let mut random = Random(3);
        let (width, height) = (13, 9);
        for _ in 0..60 {
            let mut raster = Raster::new(width, height);
            let mut shapes = Vec::new();
            for _ in 0..1 + random.below(5) {
                let place = |random: &mut Random| (6.5 + 9.0 * random.value(), 4.5 + 7.0 * random.value());
                let outline: Vec<Place> = (0..3 + random.below(5)).map(|_| place(&mut random)).collect();
                let group = random.one_of(&[Group::Glyphs, Group::Strokes, Group::Border]);
                raster.add(&outline, group);
                shapes.push((outline, group));
            }
            let cover = raster.cover();
            for sample in 0..width * height {
                let (mut letters, mut all) = (0, 0);
                for part in 0..16 * 64 {
                    let x = (sample % width) as f64 + ((part % 64) as f64 + 0.5) / 64.0;
                    let y = (sample / width) as f64 + ((part / 64) as f64 + 0.5) / 16.0;
                    let is_in = |group: Group| shapes.iter().filter(|shape| shape.1 == group).map(|shape| winding(&shape.0, (x, y))).sum::<i32>() != 0;
                    let is_letter = is_in(Group::Glyphs) || is_in(Group::Strokes);
                    letters += is_letter as i32;
                    all += (is_letter || is_in(Group::Border)) as i32;
                }
                for (is, parts) in [(cover.letters[sample], letters), (cover.all[sample], all)] {
                    assert!((is as i32 - parts / 4).abs() <= 6, "{sample}: {is} instead of {}", parts / 4);
                }
            }
        }
    }

    /// The plain form of the calculation, which fills each cut from crossing to crossing.
    fn plain(raster: &Raster) -> Cover {
        let size = raster.width * raster.height;
        let mut cover = Cover { letters: vec![0; size], all: vec![0; size] };
        for number in 0..raster.height * CUTS {
            let y = (number as f64 + 0.5) / CUTS as f64;
            let mut cut = Vec::new();
            for (&(top, bottom), mark) in raster.sides.iter().zip(&raster.marks) {
                if top.1 <= y && y < bottom.1 {
                    let x = (top.0 + (y - top.1) * ((bottom.0 - top.0) / (bottom.1 - top.1))) * UNITS as f64;
                    cut.push(((x + 0.5).clamp(0.0, raster.width as f64 * UNITS as f64) as usize, mark >> 1, 1 - 2 * (mark & 1) as i32));
                }
            }
            cut.sort_by_key(|crossing| crossing.0);
            let (line, mut windings) = (number / CUTS * raster.width, [0; 3]);
            for pair in cut.windows(2) {
                windings[pair[0].1 as usize] += pair[0].2;
                let is_letter = windings[0] != 0 || windings[1] != 0;
                for unit in pair[0].0..pair[1].0 {
                    let sample = line + unit / UNITS as usize;
                    cover.letters[sample] += is_letter as u16;
                    cover.all[sample] += (is_letter || windings[2] != 0) as u16;
                }
            }
        }
        for sample in cover.letters.iter_mut().chain(&mut cover.all) {
            *sample /= CUTS as u16;
        }
        cover
    }

    /// Many outlines on top of each other, with corners exactly on cuts and samples.
    #[test]
    fn the_fast_and_the_plain_form_give_the_same() {
        let mut random = Random(8);
        for round in 0..400 {
            let (width, height) = (random.below(24) as usize, random.below(12) as usize);
            let mut raster = Raster::new(width, height);
            for _ in 0..random.below(12) {
                let is_even = round % 2 == 0;
                let place = |random: &mut Random| {
                    let (x, y) = (12.0 + 16.0 * random.value(), 6.0 + 9.0 * random.value());
                    if is_even { (x.round(), (y * 32.0).round() / 32.0) } else { (x, y) }
                };
                let outline: Vec<Place> = (0..1 + random.below(7)).map(|_| place(&mut random)).collect();
                raster.add(&outline, random.one_of(&[Group::Glyphs, Group::Strokes, Group::Border]));
            }
            let (fast, plain) = (raster.cover(), plain(&raster));
            assert_eq!((fast.letters, fast.all), (plain.letters, plain.all), "round {round}");
        }
    }

    #[test]
    fn a_whole_sample_is_covered_completely_and_no_other() {
        let mut raster = Raster::new(4, 3);
        raster.add(&[(1.0, 1.0), (3.0, 1.0), (3.0, 2.0), (1.0, 2.0)], Group::Glyphs);
        // The same place twice in the other direction is still outside of nothing else.
        raster.add(&[(1.0, 1.0), (1.0, 2.0), (3.0, 2.0), (3.0, 1.0)], Group::Border);
        let cover = raster.cover();
        assert_eq!(cover.letters, [0, 0, 0, 0, 0, FULL, FULL, 0, 0, 0, 0, 0]);
        assert_eq!(cover.all, cover.letters);
        // Nothing at all.
        let empty = Raster::new(0, 0).cover();
        assert!(empty.letters.is_empty() && Raster::new(2, 2).cover().all == [0; 4]);
    }
}
