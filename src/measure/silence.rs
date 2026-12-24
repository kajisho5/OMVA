//! Silent segments of interleaved samples (silence specification §2).

use crate::math::log10;

fn is_silent(samples: &[f64], channels: usize, frame: usize, amp: f64) -> bool {
    for c in 0..channels {
        if samples[frame * channels + c].abs() > amp {
            return false;
        }
    }
    true
}

fn frame_peak(samples: &[f64], channels: usize, frame: usize) -> f64 {
    let mut m = 0.0f64;
    for c in 0..channels {
        let a = samples[frame * channels + c].abs();
        if a > m {
            m = a;
        }
    }
    m
}

/// An amplitude in dB relative to full scale; None for 0.
pub fn amp_to_dbfs(p: f64) -> Option<f64> {
    if p == 0.0 {
        None
    } else {
        Some(20.0 * log10(p))
    }
}

/// Scan 1: single forward pass, tracks run start and run peak.
///
/// Returns the runs of at least `min_samples` frames in which no channel
/// exceeds `amp`, as (first frame, frame after the last, peak amplitude).
pub fn scan_primary(
    samples: &[f64],
    channels: usize,
    frames: usize,
    amp: f64,
    min_samples: u64,
) -> Vec<(u64, u64, f64)> {
    let mut segments = Vec::new();
    let mut run_start: Option<usize> = None;
    let mut run_peak = 0.0f64;
    for i in 0..frames {
        if is_silent(samples, channels, i, amp) {
            if run_start.is_none() {
                run_start = Some(i);
                run_peak = 0.0;
            }
            let p = frame_peak(samples, channels, i);
            if p > run_peak {
                run_peak = p;
            }
        } else if let Some(s) = run_start {
            let len = (i - s) as u64;
            if len >= min_samples {
                segments.push((s as u64, i as u64, run_peak));
            }
            run_start = None;
        }
    }
    if let Some(s) = run_start {
        let len = (frames - s) as u64;
        if len >= min_samples {
            segments.push((s as u64, frames as u64, run_peak));
        }
    }
    segments
}

/// Scan 2: block-wise pass (1024 frames per block); does not share run
/// tracking code with [`scan_primary`], whose segments it checks.
pub fn scan_blockwise(
    samples: &[f64],
    channels: usize,
    frames: usize,
    amp: f64,
    min_samples: u64,
) -> Vec<(u64, u64)> {
    const BLOCK: usize = 1024;
    let mut segments = Vec::new();
    let mut run_start: Option<usize> = None;
    let mut i = 0usize;
    while i < frames {
        let block_end = std::cmp::min(i + BLOCK, frames);
        let mut all_silent = true;
        let mut any_silent = false;
        for j in i..block_end {
            if is_silent(samples, channels, j, amp) {
                any_silent = true;
            } else {
                all_silent = false;
            }
        }
        if all_silent {
            if run_start.is_none() {
                run_start = Some(i);
            }
        } else if !any_silent {
            if let Some(s) = run_start {
                let len = (i - s) as u64;
                if len >= min_samples {
                    segments.push((s as u64, i as u64));
                }
                run_start = None;
            }
        } else {
            for j in i..block_end {
                if is_silent(samples, channels, j, amp) {
                    if run_start.is_none() {
                        run_start = Some(j);
                    }
                } else if let Some(s) = run_start {
                    let len = (j - s) as u64;
                    if len >= min_samples {
                        segments.push((s as u64, j as u64));
                    }
                    run_start = None;
                }
            }
        }
        i = block_end;
    }
    if let Some(s) = run_start {
        let len = (frames - s) as u64;
        if len >= min_samples {
            segments.push((s as u64, frames as u64));
        }
    }
    segments
}
