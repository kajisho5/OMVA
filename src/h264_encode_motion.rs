//! The search for the motion of a macroblock. Specification: docs/encode-spec.md, §7.

use super::*;

/// How many steps the search goes at most.
const STEPS: usize = 24;

/// A macroblock that would take more bits than this, about, is searched for thoroughly:
/// so far across and down.
const MUCH_LEFT: u32 = 96;
const CLOSE_BY: [i32; 2] = [12, 2];

/// The quadrants of each partition, by the shape of the macroblock.
const QUADRANTS: [&[&[usize]]; 4] = [&[&[0, 1, 2, 3]], &[&[0, 1], &[2, 3]], &[&[0, 2], &[1, 3]], &[&[0], &[1], &[2], &[3]]];

/// How many bits the shape of an inter macroblock takes, about. In a B picture the
/// undivided one states it together with [`USE_BITS`].
const SHAPE_BITS: [[u32; 4]; 2] = [[1, 3, 3, 6], [0, 6, 6, 6]];

/// How many bits it takes in a B picture to say that a partition uses one picture, and
/// that it uses two, about.
const USE_BITS: [[u32; 2]; 4] = [[3, 6], [0, 1], [0, 1], [3, 5]];

const AROUND: [[i16; 2]; 8] = [[-1, 0], [1, 0], [0, -1], [0, 1], [-1, -1], [1, -1], [-1, 1], [1, 1]];

/// The motion of a macroblock, and what it costs.
pub struct Moved {
    pub inter: InterMb,
    /// For each list, the number of the picture that each quadrant refers to, and the vector.
    /// `None` where the direct prediction decides.
    pub vectors: [[Option<(i8, [i16; 2])>; 4]; 2],
    pub cost: u32,
}

/// The direct prediction of a macroblock of a B picture: its motion, and what it leaves of
/// each quadrant.
pub struct Direct<'a> {
    pub motion: &'a MbInfo,
    pub left: [u32; 4],
}

/// A place in whole samples.
#[derive(Clone, Copy)]
struct Found {
    cost: u32,
    place: [i32; 2],
    /// The number of the reference picture in its list.
    number: i8,
}

/// The best place for each partition of each shape.
type Best = [[Found; 4]; 4];

/// The motion of a partition from one reference picture.
struct Side<'a> {
    reference: &'a RefPic,
    number: i8,
    mv: [i16; 2],
    /// What the vector is predicted from.
    predicted: [i16; 2],
    cost: u32,
}

/// The prediction from the other side, and the weights of both. Those of the side that moves
/// come first.
type Other<'a> = (&'a mc::Block<16>, Option<mc::Weights>);

/// The macroblock that the search compares with.
struct Target<'a> {
    source: &'a Source,
    /// Each quadrant four times, for as many vectors at once.
    quarters: [Blocks; 4],
}

impl<'a> Target<'a> {
    fn of(source: &'a Source) -> Target<'a> {
        let quarters = std::array::from_fn(|q| {
            let (x, y) = (q % 2 * 8, q / 2 * 8);
            Blocks::of(&std::array::from_fn(|j| std::array::from_fn(|i| source.samples.luma[y + j % 8][x + i % 8])))
        });
        Target { source, quarters }
    }

    /// What up to four vectors leave of a partition. With `other`, the prediction is the
    /// mean of both, with its weights.
    fn left(&self, reference: &RefPic, at: Place, quadrants: &[usize], vectors: &[[i16; 2]], other: Option<Other>) -> R<[u32; 4]> {
        let mut costs = [0; 4];
        if quadrants.len() == 4 {
            for (cost, &mv) in costs.iter_mut().zip(vectors) {
                let mut moved = whole(reference, at, mv)?;
                if let Some(other) = other {
                    moved = mc::combine(&moved, other.0, other.1);
                }
                *cost = by_quadrant(left_over(&self.source.blocks, &Blocks::of(&moved))).iter().sum();
            }
            return Ok(costs);
        }
        for &q in quadrants {
            let mut tried = [[0; 16]; 16];
            for (number, &mv) in vectors.iter().enumerate() {
                let mut moved = quarter(reference, at, q, mv)?;
                if let Some(other) = other {
                    let (other, weights) = other;
                    let other = std::array::from_fn(|j| std::array::from_fn(|i| other[q / 2 * 8 + j][q % 2 * 8 + i]));
                    moved = mc::combine(&moved, &other, weights);
                }
                put_block(&mut tried, number, &moved);
            }
            let left = by_quadrant(left_over(&self.quarters[q], &Blocks::of(&tried)));
            costs.iter_mut().zip(left).for_each(|(cost, left)| *cost += left);
        }
        Ok(costs)
    }
}

/// The places that [`in_a_row`] can compare at most.
const PLACES: usize = 2 * CLOSE_BY[0] as usize + 1;

/// The sum of the absolute differences for each quadrant of a macroblock, for `count` places
/// beside each other. The first one begins with the first of these samples.
#[inline(never)]
fn in_a_row(source: &mc::Block<16>, samples: &[u8], stride: usize, count: usize) -> impl Iterator<Item = [u32; 4]> {
    let mut sums = [[0; 4]; PLACES];
    for (y, row) in source.iter().enumerate() {
        let (row, _) = row.as_chunks();
        for (sums, other) in sums.iter_mut().zip(samples[y * stride..][..count + 15].windows(16)) {
            let (other, _) = other.as_chunks();
            sums[y / 8 * 2] += distance(&row[0], &other[0]);
            sums[y / 8 * 2 + 1] += distance(&row[1], &other[1]);
        }
    }
    sums.into_iter().take(count)
}

/// The prediction of a whole macroblock.
fn whole(reference: &RefPic, at: Place, mv: [i16; 2]) -> R<mc::Block<16>> {
    let plane = reference.plane(0, mc::first_luma_row(at.y as i32, mv, reference.luma_h))?;
    Ok(mc::luma::<16, 21>(plane, at.x as i32, at.y as i32, mv))
}

/// The prediction of a quadrant.
fn quarter(reference: &RefPic, at: Place, q: usize, mv: [i16; 2]) -> R<mc::Block<8>> {
    let (x, y) = ((at.x + q % 2 * 8) as i32, (at.y + q / 2 * 8) as i32);
    let plane = reference.plane(0, mc::first_luma_row(y, mv, reference.luma_h))?;
    Ok(mc::luma::<8, 13>(plane, x, y, mv))
}

/// The prediction of a partition. The other quadrants are of no use.
fn part(reference: &RefPic, at: Place, quadrants: &[usize], mv: [i16; 2]) -> R<mc::Block<16>> {
    if quadrants.len() == 4 {
        return whole(reference, at, mv);
    }
    let mut block = [[0; 16]; 16];
    for &q in quadrants {
        put_block(&mut block, q, &quarter(reference, at, q, mv)?);
    }
    Ok(block)
}

/// How many bits a motion vector difference takes, about: those of se(v).
#[inline(always)]
fn vector_bits(mv: [i16; 2], predicted: [i16; 2]) -> u32 {
    let bits = |a: i16, b: i16| 2 * (32 - (2 * (a as i32 - b as i32).unsigned_abs()).max(1).leading_zeros()) - 1;
    bits(mv[0], predicted[0]) + bits(mv[1], predicted[1])
}

/// A vector over the distance `from`, for the distance `to`.
fn scaled(mv: [i16; 2], from: i32, to: i32) -> [i16; 2] {
    if from == to || from == 0 {
        return mv;
    }
    mv.map(|v| (v as i32 * to / from).clamp(i16::MIN as i32, i16::MAX as i32) as i16)
}

impl Slice<'_> {
    /// How many bits it takes to say which picture of a list is meant, about.
    fn number_bits(&self, list: usize, number: i8) -> u32 {
        if self.references[list].len() > 1 { [1, 3, 4][number as usize] } else { 0 }
    }

    /// How far a vector can point in whole samples: from and to, across and down. A block
    /// may lie outside the picture, but further out nothing changes. A vector may reach 2048
    /// samples to the side (§A.3), and as far up and down as the level allows. Quarters of
    /// a sample come on top.
    fn limits(&self, reference: &RefPic, at: Place) -> [(i32, i32); 2] {
        let (x, y, width, height) = (at.x as i32, at.y as i32, reference.luma_w as i32, reference.luma_h as i32);
        [
            ((-x - 24).max(3 - 2048), (width - x + 8).min(2048 - 4)),
            ((-y - 24).max(3 - self.reach), (height - y + 8).min(self.reach - 4)),
        ]
    }

    /// Looks for the motion of a macroblock. `direct` is there in a B picture.
    pub fn search(&self, dec: &Decoder, at: Place, source: &Source, direct: Option<&Direct>) -> R<Moved> {
        let mut best = [[[Found { cost: u32::MAX, place: [0; 2], number: 0 }; 4]; 4]; 2];
        for (list, best) in best.iter_mut().enumerate() {
            let (mut nearest, mut is_trap) = (None, true);
            for number in 0..self.references[list].len() {
                let (found, was_trapped) = self.look_in(dec, at, source, (list, number), nearest, is_trap, best)?;
                is_trap = was_trapped;
                nearest = nearest.or(Some((found, self.number - self.references[list][number].id)));
            }
        }
        // The best shape besides the undivided macroblock is refined as well, if
        // it looks better than that one.
        let costs: [u32; 4] = std::array::from_fn(|shape| {
            let cost = |p: usize| {
                let one = best[0][shape][p].cost.min(best[1][shape][p].cost);
                direct.filter(|_| shape == 3).map_or(one, |direct| one.min(direct.left[p]))
            };
            (0..QUADRANTS[shape].len()).map(cost).sum::<u32>() + self.bits(SHAPE_BITS[self.is_b() as usize][shape])
        });
        let target = Target::of(source);
        let mut found = self.refine(dec, at, &target, 0, &best, direct)?;
        if let Some(direct) = direct {
            let cost = direct.left.iter().sum::<u32>() + self.bits(1);
            if cost <= found.cost {
                found = Moved { inter: InterMb { direct16: true, ..InterMb::new() }, vectors: [[None; 4]; 2], cost };
            }
        }
        if let Some(shape) = (1..4).min_by_key(|&shape| costs[shape]).filter(|&shape| costs[shape] < costs[0]) {
            let divided = self.refine(dec, at, &target, shape, &best, direct)?;
            if divided.cost < found.cost {
                found = divided;
            }
        }
        Ok(found)
    }

    /// Looks in one reference picture, stated by its list and its number, for the best
    /// places in whole samples. `nearest` is the vector to another picture of the list and
    /// its distance. The result is the vector for the undivided macroblock.
    fn look_in(
        &self,
        dec: &Decoder,
        at: Place,
        source: &Source,
        (list, number): (usize, usize),
        nearest: Option<([i16; 2], i32)>,
        is_trap: bool,
        best: &mut Best,
    ) -> R<([i16; 2], bool)> {
        let reference = &*self.references[list][number];
        let distance = self.number - reference.id;
        let predicted = Predictor::new().predict(dec, at.addr, list, 0, 0, number as i8);
        let limits = self.limits(reference, at);
        let within = |mv: [i32; 2]| -> [i32; 2] { std::array::from_fn(|k| mv[k].clamp(limits[k].0, limits[k].1)) };
        let number_bits = self.number_bits(list, number as i8);
        let least = std::cell::Cell::new(u32::MAX);
        let judge = |place: [i32; 2], found: [u32; 4], best: &mut Best| -> bool {
            let mv = place.map(|v| (4 * v) as i16);
            let vector = self.bits(vector_bits(mv, predicted) + number_bits);
            for (shape, best) in best.iter_mut().enumerate() {
                for (quadrants, best) in QUADRANTS[shape].iter().zip(best) {
                    let cost = quadrants.iter().map(|&q| found[q]).sum::<u32>() + vector;
                    if cost < best.cost {
                        *best = Found { cost, place, number: number as i8 };
                    }
                }
            }
            let cost = found.iter().sum::<u32>() + vector;
            let is_better = cost < least.get();
            least.set(least.get().min(cost));
            is_better
        };
        let look = |place: [i32; 2], best: &mut Best| -> R<bool> {
            let found = distances(&source.samples.luma, &whole(reference, at, place.map(|v| (4 * v) as i16))?);
            Ok(judge(place, found, best))
        };

        // Vectors of other blocks count for the distance in time to this picture.
        let own = |other: &MbInfo, list: usize, q: usize, block: usize, from: i32| {
            let is_used = other.kind == MbKind::Inter && other.ref_idx[list][q] >= 0;
            is_used.then(|| scaled(other.mv[list][block], from - other.ref_id[list][q], distance))
        };
        let beside = [(-1, 0), (0, -1), (1, -1)].into_iter().filter_map(|(dx, dy)| dec.neighbour(at.addr, dx, dy));
        let beside = beside.flat_map(|other| [0, 1].map(|list| own(&dec.pic.mbs[other], list, 3, 15, self.number)));
        let there = reference.mb(at.x / 16, at.y / 16)?;
        let there = [0, 1].map(|list| own(there, list, 0, 0, reference.id));
        let nearest = nearest.map(|(mv, from)| scaled(mv, from, distance));
        let path = self.paths[list][number].at(at.x + 8, at.y + 8);
        let candidates = [Some([0; 2])].into_iter().chain(beside).chain(there).chain([nearest, Some(path)]);

        let whole = |mv: [i16; 2]| within(mv.map(|v| (v as i32 + 2) >> 2));
        let mut centre = whole(predicted);
        look(centre, &mut *best)?;
        let mut tried = vec![centre];
        for place in candidates.flatten().map(whole) {
            if !tried.contains(&place) {
                tried.push(place);
                if look(place, &mut *best)? {
                    centre = place;
                }
            }
        }
        // A hexagon goes on to its best corner, and a square ends the search.
        const HEXAGON: [[i32; 2]; 6] = [[-2, 0], [2, 0], [-1, -2], [1, -2], [-1, 2], [1, 2]];
        for _ in 0..STEPS {
            let from = centre;
            for step in HEXAGON {
                let place = within([from[0] + step[0], from[1] + step[1]]);
                if look(place, &mut *best)? {
                    centre = place;
                }
            }
            if centre == from {
                break;
            }
        }
        // Where a fine pattern repeats itself, the steps end at the first place that looks better
        // than those around it. So where much is left, everything close by is looked at, as far
        // as it lies within the picture.
        let from = centre;
        if is_trap && least.get() > self.bits(MUCH_LEFT) {
            let corner = [at.x as i32, at.y as i32];
            let size = [reference.luma_w as i32, reference.luma_h as i32];
            let [columns, rows] = [0, 1].map(|k| {
                let (first, last) = (limits[k].0.max(-corner[k]), limits[k].1.min(size[k] - 16 - corner[k]));
                (centre[k] - CLOSE_BY[k]).max(first)..=(centre[k] + CLOSE_BY[k]).min(last)
            });
            if !columns.is_empty() {
                for y in rows {
                    let plane = reference.plane(0, (corner[1] + y) as usize)?;
                    let first = ((corner[1] + y) as usize - plane.first_row) * plane.width;
                    let begin = first + (corner[0] + columns.start()) as usize;
                    let end = first + (corner[0] + columns.end()) as usize + 16;
                    for (x, found) in columns.clone().zip(in_a_row(&source.samples.luma, &plane.samples[begin..], plane.width, end - begin - 15)) {
                        if judge([x, y], found, &mut *best) {
                            centre = [x, y];
                        }
                    }
                }
            }
        }
        let was_trapped = centre != from;
        let from = centre;
        for step in AROUND {
            let place = within([from[0] + step[0] as i32, from[1] + step[1] as i32]);
            if look(place, &mut *best)? {
                centre = place;
            }
        }
        Ok((centre.map(|v| (4 * v) as i16), was_trapped))
    }

    /// Goes from the vector of `side` to the best one around it, `step` quarters of a sample
    /// away. `more` is what the partition costs besides this side.
    fn step(&self, at: Place, target: &Target, quadrants: &[usize], side: &mut Side, step: i16, other: Option<Other>, more: u32) -> R<()> {
        let limits = self.limits(side.reference, at);
        let is_allowed = |mv: &[i16; 2]| (0..2).all(|k| (4 * limits[k].0 - 3..=4 * limits[k].1 + 3).contains(&(mv[k] as i32)));
        let mut vectors = [[0; 2]; 9];
        let mut count = 0;
        let own = (side.cost == u32::MAX).then_some(side.mv);
        let around = AROUND.map(|[dx, dy]| [side.mv[0] + dx * step, side.mv[1] + dy * step]);
        for mv in own.into_iter().chain(around.into_iter().filter(is_allowed)) {
            vectors[count] = mv;
            count += 1;
        }
        for vectors in vectors[..count].chunks(4) {
            let left = target.left(side.reference, at, quadrants, vectors, other)?;
            for (&mv, left) in vectors.iter().zip(left) {
                let cost = left + self.bits(vector_bits(mv, side.predicted)) + more;
                if cost < side.cost {
                    (side.cost, side.mv) = (cost, mv);
                }
            }
        }
        Ok(())
    }

    /// Refines the motion of each partition to quarters of a sample, and chooses whether it
    /// uses one picture or, in a B picture, the mean of two or the direct prediction.
    fn refine(&self, dec: &Decoder, at: Place, target: &Target, shape: usize, best: &[Best; 2], direct: Option<&Direct>) -> R<Moved> {
        let mut inter = InterMb { shape: shape as u8, ..InterMb::new() };
        let mut predictor = Predictor::new();
        let mut vectors = [[None; 4]; 2];
        let mut total = self.bits(SHAPE_BITS[self.is_b() as usize][shape]);
        let [one, two] = if self.is_b() { USE_BITS[shape].map(|bits| self.bits(bits)) } else { [0; 2] };
        for (partition, quadrants) in QUADRANTS[shape].iter().enumerate() {
            let mut sides: [Option<Side>; 2] = [None, None];
            for (list, side) in sides.iter_mut().enumerate().filter(|(list, _)| !self.references[*list].is_empty()) {
                let Found { place, number, .. } = best[list][shape][partition];
                let predicted = predictor.predict(dec, at.addr, list, shape as u8, partition, number);
                let mv = place.map(|v| (4 * v) as i16);
                let mut new = Side { reference: &self.references[list][number as usize], number, mv, predicted, cost: u32::MAX };
                for step in [2, 1] {
                    self.step(at, target, quadrants, &mut new, step, None, one + self.bits(self.number_bits(list, number)))?;
                }
                *side = Some(new);
            }
            let costs = sides.each_ref().map(|side| side.as_ref().map_or(u32::MAX, |side| side.cost));
            let mut cost = costs[0].min(costs[1]);
            let mut uses = [costs[0] <= costs[1], costs[0] > costs[1]];
            if let [Some(front), Some(behind)] = &mut sides {
                let mean = self.mean(at, target, quadrants, [front, behind], two)?;
                if mean.cost < cost {
                    (cost, uses) = (mean.cost, [true; 2]);
                    (front.mv, behind.mv) = (mean.vectors[0], mean.vectors[1]);
                }
            }
            if let Some(direct) = direct.filter(|_| shape == 3) {
                let left = direct.left[partition] + self.bits(1);
                if left <= cost {
                    total += left;
                    inter.sub_direct[partition] = true;
                    predictor.choose_direct(partition, direct.motion);
                    continue;
                }
            }
            total += cost;
            inter.part_pred[partition] = uses;
            for (list, side) in sides.iter().enumerate() {
                let Some(side) = side.as_ref().filter(|_| uses[list]) else {
                    predictor.choose(list, shape as u8, partition, -1, [0; 2]);
                    quadrants.iter().for_each(|&q| vectors[list][q] = Some((-1, [0; 2])));
                    continue;
                };
                predictor.choose(list, shape as u8, partition, side.number, side.mv);
                quadrants.iter().for_each(|&q| vectors[list][q] = Some((side.number, side.mv)));
                inter.ref_idx[list][partition] = side.number;
                inter.mvd[list][partition][0] = std::array::from_fn(|k| side.mv[k] - side.predicted[k]);
            }
        }
        Ok(Moved { inter, vectors, cost: total })
    }

    /// The mean of the predictions from both sides. Each vector may move by a quarter of a
    /// sample while the other one stays. `more` is what it costs to say that there are two.
    fn mean(&self, at: Place, target: &Target, quadrants: &[usize], sides: [&Side; 2], more: u32) -> R<Mean> {
        let side = |list: usize| Side { cost: u32::MAX, ..*sides[list] };
        let numbers = self.bits(self.number_bits(0, sides[0].number)) + self.bits(self.number_bits(1, sides[1].number));
        let vector = |list: usize, mv: [i16; 2]| self.bits(vector_bits(mv, sides[list].predicted));
        let weights = match self.is_weighted {
            true => inter::weights_by_distance(self.poc, sides.map(|side| side.reference.poc)),
            false => None,
        };
        let turned = weights.map(|(log, front, _, behind, _)| (log, behind, 0, front, 0));
        let behind = part(sides[1].reference, at, quadrants, sides[1].mv)?;
        let mut first = side(0);
        self.step(at, target, quadrants, &mut first, 1, Some((&behind, weights)), more + numbers + vector(1, sides[1].mv))?;
        let front = part(first.reference, at, quadrants, first.mv)?;
        let mut second = side(1);
        self.step(at, target, quadrants, &mut second, 1, Some((&front, turned)), more + numbers + vector(0, first.mv))?;
        Ok(Mean { vectors: [first.mv, second.mv], cost: second.cost })
    }
}

struct Mean {
    vectors: [[i16; 2]; 2],
    cost: u32,
}
