//! Window / fade helpers.

use std::f64::consts::PI;

/// Raised-cosine fade-in over the first `n` samples.
pub fn fade_in(x: &mut [f64], n: usize) {
    let n = n.min(x.len());
    for (i, v) in x.iter_mut().take(n).enumerate() {
        *v *= 0.5 * (1.0 - (PI * i as f64 / n as f64).cos());
    }
}

/// Raised-cosine fade-out over the last `n` samples.
pub fn fade_out(x: &mut [f64], n: usize) {
    let len = x.len();
    let n = n.min(len);
    for i in 0..n {
        // i = 0 is the last sample (gain ~0), i = n-1 is the first faded sample (gain ~1).
        x[len - 1 - i] *= 0.5 * (1.0 - (PI * i as f64 / n as f64).cos());
    }
}

/// Tukey (tapered cosine) window applied in place; `taper` is the fraction of the length
/// faded on *each* side (0.0 = rectangular, 0.5 = Hann).
pub fn tukey(x: &mut [f64], taper: f64) {
    let n = ((x.len() as f64) * taper.clamp(0.0, 0.5)) as usize;
    fade_in(x, n);
    fade_out(x, n);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fades_are_monotonic_and_bounded() {
        let mut x = vec![1.0; 10];
        fade_in(&mut x, 4);
        assert_eq!(x[0], 0.0);
        assert!(x[1] < x[2] && x[2] < x[3] && x[3] < 1.0);
        assert_eq!(x[4], 1.0);
        let mut y = vec![1.0; 10];
        fade_out(&mut y, 4);
        assert_eq!(y[9], 0.0);
        assert!(y[8] < y[7] && y[7] < y[6]);
        assert_eq!(y[5], 1.0);
    }
}
