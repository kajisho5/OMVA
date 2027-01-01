//! Which levels a block gets, so that what they lose and the bits that they take are worth
//! it together.
//!
//! A level can be one less than the nearest one. That loses more, and takes fewer bits: a
//! level of 0 needs no sign, and the levels of a block take their contexts from each
//! other. So the levels are chosen together. From the last position to the first, which is
//! the order in which the levels are written, the best choice so far is kept for each of
//! the eight states that the contexts of the next level depend on (§9.3.3.1.3). The
//! contexts themselves are taken to stay as they are at the beginning of the block.

use super::{Contexts, ABS_BASE, CBF_BASE, LAST_8X8, LAST_BASE, SIG_8X8, SIG_BASE};

/// How many bits the less probable bin takes, in 1 / 256, by the state of the context. A
/// state stands for the probability 0.5 · 0.0375^(state / 63) (§9.3.1.2).
#[rustfmt::skip]
const LESS_PROBABLE: [u16; 64] = [
    256, 275, 294, 314, 333, 352, 371, 391, 410, 429, 448, 468, 487, 506, 525, 545,
    564, 583, 602, 622, 641, 660, 679, 699, 718, 737, 756, 776, 795, 814, 833, 853,
    872, 891, 910, 930, 949, 968, 987, 1007, 1026, 1045, 1064, 1084, 1103, 1122, 1141, 1161,
    1180, 1199, 1218, 1238, 1257, 1276, 1295, 1315, 1334, 1353, 1372, 1392, 1411, 1430, 1449, 1469,
];

/// The same for the more probable bin.
#[rustfmt::skip]
const MORE_PROBABLE: [u16; 64] = [
    256, 238, 221, 206, 192, 180, 168, 157, 148, 139, 130, 122, 115, 108, 102, 96,
    90, 85, 80, 76, 72, 68, 64, 60, 57, 54, 51, 48, 46, 43, 41, 39,
    37, 35, 33, 31, 29, 28, 26, 25, 24, 22, 21, 20, 19, 18, 17, 16,
    15, 15, 14, 13, 12, 12, 11, 11, 10, 10, 9, 9, 8, 8, 7, 7,
];

/// Both by the context, whose last bit is the more probable bin, and by the bin.
static BITS: [u16; 256] = {
    let mut bits = [0; 256];
    let mut i = 0;
    while i < 256 {
        let (state, probable, bin) = (i >> 2, i >> 1 & 1, i & 1);
        bits[i] = if bin == probable { MORE_PROBABLE[state] } else { LESS_PROBABLE[state] };
        i += 1;
    }
    bits
};

/// What is known about a block after its choice.
#[derive(Clone, Copy)]
pub struct Choice<const N: usize> {
    pub levels: [i32; N],
    /// What it loses and what its bits cost.
    pub cost: u64,
}

const STATES: usize = 8;

/// The contexts of a level in each state: `one` and `more` of `Writer::levels`. In state 0
/// there is no level yet.
const ONE: [usize; STATES] = [1, 2, 3, 4, 0, 0, 0, 0];
const MORE: [usize; STATES] = [0, 0, 0, 0, 1, 2, 3, 4];
/// The state behind a level of 1, and behind a larger one.
const AFTER_ONE: [u8; STATES] = [1, 2, 3, 3, 4, 5, 6, 7];
const AFTER_MORE: [u8; STATES] = [4, 4, 4, 4, 5, 6, 7, 7];

/// More than any choice costs. The sum of two of them still fits.
const NEVER: i64 = i64::MAX / 4;

/// Chooses the levels of a block. `values` are its coefficients in 1 / 256 of a step, in
/// the order of the scan, and less than 2^20. `flag` is the increment for coded_block_flag,
/// if the block has one. `price` is what 1 / 256 of a bit costs, in 1 / 65536 of a squared
/// step. Of equal choices, the one with the larger level wins.
// The sums wrap, but never do: 64 squares of less than 2^40 are less than 2^46.
#[inline(never)]
pub fn choose<const CAT: usize, const N: usize>(contexts: &Contexts, values: &[i32; N], flag: Option<usize>, price: u64) -> Choice<N> {
    let price = price as i64;
    let bits = |ctx: usize, bin: bool| BITS[(contexts[ctx & 511] as usize & 127) << 1 | bin as usize] as i64;
    let [without, with] = [false, true].map(|bin| flag.map_or(0, |flag| bits(CBF_BASE[CAT] + flag, bin) * price));
    let (mut nothing, mut largest) = (0i64, 0);
    for value in values {
        nothing = nothing.wrapping_add(*value as i64 * *value as i64);
        largest = largest.max(value.unsigned_abs());
    }
    let mut best = Choice { levels: [0; N], cost: (nothing + without) as u64 };
    if largest < 128 {
        return best;
    }

    // What each state costs more than a block without levels. `zeros` is to be added for the
    // states with a level: what the positions without one cost since then.
    let mut costs = [NEVER; STATES];
    costs[0] = 0;
    let mut zeros = 0;
    // For each position that can have a level, and for each state: the state before, and
    // the level.
    let mut steps = [[(0u8, 0i32); STATES]; N];
    for p in (0..N).rev() {
        let size = values[p].unsigned_abs() as i32;
        let nearest = (size + 128) >> 8;
        let (sig, end) = if CAT == 5 { (SIG_8X8[p.min(62)] as usize, LAST_8X8[p.min(62)] as usize) } else { (p, p) };
        // The last position needs no flags: a block that comes to it has a level there.
        let flag = |ctx: usize, bin: bool| if p == N - 1 { 0 } else { bits(ctx, bin) };
        let zero = flag(SIG_BASE[CAT] + sig, false) * price;
        if nearest == 0 {
            if costs[1..] != [NEVER; STATES - 1] {
                zeros += zero;
            }
            continue;
        }
        let some = flag(SIG_BASE[CAT] + sig, true) + 256; // with the sign
        let some = [some + flag(LAST_BASE[CAT] + end, true), some + flag(LAST_BASE[CAT] + end, false)];
        let mut next = costs.map(|cost| cost.wrapping_add(zero));
        next[0] = 0;
        steps[p] = std::array::from_fn(|state| (state as u8, 0));
        for level in (1.max(nearest - 1)..=nearest).rev() {
            // (size - 256 · level)² - size²
            let lost = 256 * level as i64 * (256 * level as i64 - 2 * size as i64);
            for state in 0..STATES {
                if costs[state] >= NEVER {
                    continue;
                }
                let first = ABS_BASE[CAT] + ONE[state];
                let size = if level == 1 {
                    bits(first, false)
                } else {
                    let ctx = ABS_BASE[CAT] + 5 + MORE[state];
                    let rest = if level < 15 { bits(ctx, false) } else { 256 * suffix(level - 15) };
                    bits(first, true) + (level.min(15) - 2) as i64 * bits(ctx, true) + rest
                };
                let begin = if state == 0 { -zeros } else { 0 };
                let cost = costs[state] + begin + lost + (some[(state > 0) as usize] + size) * price;
                let to = if level == 1 { AFTER_ONE[state] } else { AFTER_MORE[state] } as usize;
                if cost < next[to] {
                    (next[to], steps[p][to]) = (cost, (state as u8, level));
                }
            }
        }
        costs = next;
    }
    let (mut state, mut least) = (0, without);
    for (s, &cost) in costs.iter().enumerate().skip(1) {
        let cost = cost + zeros + with;
        if cost < least {
            (state, least) = (s, cost);
        }
    }
    if state > 0 {
        best.cost = (nothing + least) as u64;
        for (p, level) in best.levels.iter_mut().enumerate().filter(|(p, _)| values[*p].unsigned_abs() >= 128) {
            let (before, size) = steps[p][state];
            *level = if values[p] < 0 { -size } else { size };
            state = before as usize;
        }
    }
    best
}

/// How many bits the suffix of a large level has (UEG0, §9.3.2.3).
fn suffix(value: i32) -> i64 {
    2 * (value as u32 + 1).ilog2() as i64 + 1
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::h264::cabac::write::Writer;
    use crate::h264::SliceKind;
    use crate::test_files::Random;

    /// The tables hold the logarithms of the probabilities.
    #[test]
    fn bits_are_the_logarithms() {
        for state in 0..64 {
            let less = 0.5 * 0.0375f64.powf(state as f64 / 63.0);
            for (probability, bits) in [(less, LESS_PROBABLE[state]), (1.0 - less, MORE_PROBABLE[state])] {
                assert!((-256.0 * probability.log2() - bits as f64).abs() < 0.51, "{state}: {bits}");
            }
        }
    }

    /// The cost of a block with these levels, calculated as the writer goes, step by step.
    fn cost<const CAT: usize, const N: usize>(contexts: &Contexts, values: &[i32; N], levels: &[i32; N], flag: Option<usize>, price: u64) -> u64 {
        let bits = |ctx: usize, bin: bool| BITS[(contexts[ctx] as usize) << 1 | bin as usize] as u64;
        let lost: u64 = values.iter().zip(levels).map(|(value, level)| (*value as i64 - 256 * *level as i64).pow(2) as u64).sum();
        let last = levels.iter().rposition(|&level| level != 0);
        let mut sum = flag.map_or(0, |flag| bits(CBF_BASE[CAT] + flag, last.is_some()));
        let Some(last) = last else { return lost + price * sum };
        for p in 0..=last.min(N - 2) {
            let (sig, end) = if CAT == 5 { (SIG_8X8[p] as usize, LAST_8X8[p] as usize) } else { (p, p) };
            sum += bits(SIG_BASE[CAT] + sig, levels[p] != 0);
            if levels[p] != 0 {
                sum += bits(LAST_BASE[CAT] + end, p == last);
            }
        }
        let (mut ones, mut larger) = (0, 0);
        for size in levels.iter().rev().map(|level| level.unsigned_abs() as u64).filter(|&size| size > 0) {
            sum += 256 + bits(ABS_BASE[CAT] + if larger > 0 { 0 } else { 4.min(ones + 1) }, size > 1);
            if size > 1 {
                let ctx = ABS_BASE[CAT] + 5 + 4.min(larger);
                sum += (2..size.min(15)).map(|_| bits(ctx, true)).sum::<u64>();
                sum += if size < 15 { bits(ctx, false) } else { 256 * (2 * (size - 14).ilog2() as u64 + 1) };
                larger += 1;
            } else {
                ones += 1;
            }
        }
        lost + price * sum
    }

    fn contexts(random: &mut Random) -> Contexts {
        std::array::from_fn(|_| random.below(126) as u8)
    }

    /// Nothing that could be chosen costs less: all combinations are tried.
    fn is_the_least<const CAT: usize, const N: usize>(rounds: usize, has_flag: bool) {
        let mut random = Random(CAT as u64);
        let mut different = 0;
        for round in 0..rounds {
            let contexts = contexts(&mut random);
            let mut values = [0; N];
            for _ in 0..random.below(7) {
                let size = [200, 500, 900, 6000][random.below(4) as usize];
                // The last position, too, which has no flags.
                let at = if random.below(8) == 0 { N - 1 } else { random.below(N as u64) as usize };
                values[at] = random.below(2 * size) as i32 - size as i32;
            }
            let (flag, price) = (has_flag.then(|| round % 4), [20, 26, 35, 200][random.below(4) as usize]);
            let found = choose::<CAT, N>(&contexts, &values, flag, price);
            assert_eq!(found.cost, cost::<CAT, N>(&contexts, &values, &found.levels, flag, price), "{values:?}");

            let places: Vec<_> = (0..N).filter(|&p| values[p].abs() >= 128).collect();
            let nearest = values.map(|value| (value.abs() + 128) >> 8);
            let mut least = u64::MAX;
            for mut number in 0..3usize.pow(places.len() as u32) {
                let mut levels = [0; N];
                for &p in &places {
                    levels[p] = values[p].signum() * [0, nearest[p] - 1, nearest[p]][number % 3];
                    number /= 3;
                }
                least = least.min(cost::<CAT, N>(&contexts, &values, &levels, flag, price));
            }
            assert_eq!(found.cost, least, "{values:?}");
            different += usize::from(found.levels.iter().zip(nearest).any(|(level, nearest)| level.abs() != nearest));
        }
        assert!((rounds / 5..rounds).contains(&different), "{different}");
    }

    #[test]
    fn no_other_levels_cost_less() {
        is_the_least::<2, 16>(3000, true);
        is_the_least::<4, 15>(3000, true);
        is_the_least::<5, 64>(1500, false);
    }

    /// The contexts change while a block is written, which the choice does not know. But
    /// over many blocks, its bits are those of the writer.
    #[test]
    fn the_writer_needs_about_as_many_bits() {
        let mut random = Random(8);
        let mut writer = Writer::new(vec![0xAB], 30, SliceKind::P, 0).ok().unwrap();
        let (mut expected, before) = (0, writer.bits());
        for _ in 0..3000 {
            let values: [i32; 64] = std::array::from_fn(|p| random.below(2 + 900 / (1 + p as u64)) as i32 * [-1, 1][random.below(2) as usize]);
            let found = choose::<5, 64>(writer.contexts(), &values, None, 35);
            if found.levels != [0; 64] {
                expected += cost::<5, 64>(writer.contexts(), &found.levels.map(|level| 256 * level), &found.levels, None, 1);
                writer.levels::<5>(&found.levels);
            }
        }
        let (written, expected) = ((writer.bits() - before) as f64, expected as f64 / 256.0);
        assert!(written > 15_000.0 && (written / expected - 1.0).abs() < 0.05, "{written}, {expected}");
    }
}
