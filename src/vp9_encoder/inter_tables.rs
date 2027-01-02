// VP9 §6.5.1, mv_ref_blocks for square 8×8 and 16×16 blocks (row, column).
pub(super) const SEARCH: [[(isize,isize);8];2] = [
    [(-1,0),(0,-1),(-1,-1),(-2,0),(0,-2),(-2,-1),(-1,-2),(-2,-2)],
    [(-1,0),(0,-1),(-1,1),(1,-1),(-1,-1),(-3,0),(0,-3),(-3,-3)],
];

// Evaluate §9.3.2 for each unordered pair of neighbor types. Rows and
// columns are absent, intra, LAST, GOLDEN, ALTREF, LAST+ALTREF, GOLDEN+ALTREF.
// Entries give contexts for comp_mode, comp_ref, single_ref_p1, single_ref_p2.
pub(super) const CONTEXTS: [[usize;4];28] = [
    [1,2,2,2],
    [0,2,2,2], [0,2,2,2],
    [0,3,4,2], [0,3,4,3], [0,3,4,3],
    [0,0,0,4], [0,1,0,4], [0,1,2,4], [0,0,0,4],
    [1,3,0,0], [1,3,0,0], [1,4,2,0], [1,1,0,2], [0,3,0,0],
    [3,4,2,0], [3,3,2,1], [2,4,4,1], [2,2,1,3], [3,4,1,0], [4,4,2,0],
    [3,0,1,3], [3,1,1,3], [2,1,3,3], [2,0,0,4], [3,1,0,1], [4,2,2,2], [4,0,1,3],
];

// §10.5 defaults. Both components share the same bit and fraction tables.
pub(super) const COMPOUND: [u8;5] = [239,183,119,96,41];
pub(super) const VARIABLE: [u8;5] = [50,126,123,221,226];
pub(super) const SINGLE: [[u8;2];5] = [[33,16],[77,74],[142,142],[172,170],[238,247]];
pub(super) const MODE: [[u8;3];7] = [
    [2,173,34],[7,145,85],[7,166,63],[7,94,66],[8,64,46],[17,81,31],[25,29,30],
];
pub(super) const JOINT: [u8;3] = [32,64,96];
pub(super) const CLASS: [[u8;10];2] = [
    [224,144,192,168,192,176,192,198,198,245],
    [216,128,176,160,176,176,192,198,198,208],
];
pub(super) const CLASS0: [u8;2] = [216,208];
pub(super) const CLASS0_FR: [[u8;3];2] = [[128,128,64],[96,112,64]];
pub(super) const BITS: [u8;10] = [136,140,148,160,176,192,224,234,234,240];
pub(super) const FR: [u8;3] = [64,96,64];
