//! Extracted from the VP9 v0.7 specification, section 10.
pub(super) static PARTITION: [[u8;3];16] = [
    [158, 97, 94],
    [93, 24, 99],
    [85, 119, 44],
    [62, 59, 67],
    [149, 53, 53],
    [94, 20, 48],
    [83, 53, 24],
    [52, 18, 18],
    [150, 40, 39],
    [78, 12, 26],
    [67, 33, 11],
    [24, 7, 5],
    [174, 35, 49],
    [68, 11, 27],
    [57, 15, 9],
    [12, 3, 3],
];

pub(super) static SKIP: [u8;3] = [192, 128, 64];

pub(super) const Y_DC: u8 = 137;
pub(super) const UV_DC: u8 = 144;
