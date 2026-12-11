//! Thin helpers around `realfft`/`rustfft` with cached planners.

use realfft::RealFftPlanner;
use rustfft::num_complex::Complex64;
use rustfft::FftPlanner;
use std::cell::RefCell;

thread_local! {
    static REAL: RefCell<RealFftPlanner<f64>> = RefCell::new(RealFftPlanner::new());
    static CPLX: RefCell<FftPlanner<f64>> = RefCell::new(FftPlanner::new());
}

/// Forward real FFT of `x`, zero-padded (or truncated) to `n` points.
/// Returns `n / 2 + 1` complex bins (unnormalized).
pub fn rfft(x: &[f64], n: usize) -> Vec<Complex64> {
    assert!(n >= 2, "FFT length must be >= 2");
    let fft = REAL.with(|p| p.borrow_mut().plan_fft_forward(n));
    let mut input = vec![0.0; n];
    let m = x.len().min(n);
    input[..m].copy_from_slice(&x[..m]);
    let mut out = fft.make_output_vec();
    fft.process(&mut input, &mut out).expect("realfft forward: buffer sizes are correct by construction");
    out
}

/// Inverse real FFT of a half spectrum (`n / 2 + 1` bins) back to `n` real samples,
/// normalized so that `irfft(rfft(x, n), n) == x`.
pub fn irfft(mut spec: Vec<Complex64>, n: usize) -> Vec<f64> {
    assert_eq!(spec.len(), n / 2 + 1, "spectrum length must be n/2+1");
    let fft = REAL.with(|p| p.borrow_mut().plan_fft_inverse(n));
    // realfft rejects non-zero imaginary parts in the DC / Nyquist bins.
    spec[0].im = 0.0;
    if n.is_multiple_of(2) {
        let last = spec.len() - 1;
        spec[last].im = 0.0;
    }
    let mut out = fft.make_output_vec();
    fft.process(&mut spec, &mut out).expect("realfft inverse: buffer sizes are correct by construction");
    let scale = 1.0 / n as f64;
    out.iter_mut().for_each(|v| *v *= scale);
    out
}

/// In-place unnormalized inverse complex FFT.
pub fn ifft_complex(buf: &mut [Complex64]) {
    let fft = CPLX.with(|p| p.borrow_mut().plan_fft_inverse(buf.len()));
    fft.process(buf);
}

/// Linear convolution via FFT. Output length is `a.len() + b.len() - 1`.
pub fn fft_convolve(a: &[f64], b: &[f64]) -> Vec<f64> {
    if a.is_empty() || b.is_empty() {
        return Vec::new();
    }
    let out_len = a.len() + b.len() - 1;
    let n = out_len.next_power_of_two().max(2);
    let mut fa = rfft(a, n);
    let fb = rfft(b, n);
    for (x, y) in fa.iter_mut().zip(&fb) {
        *x *= *y;
    }
    let mut r = irfft(fa, n);
    r.truncate(out_len);
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let x: Vec<f64> = (0..100).map(|i| (i as f64 * 0.37).sin()).collect();
        let y = irfft(rfft(&x, 128), 128);
        for i in 0..100 {
            assert!((x[i] - y[i]).abs() < 1e-12);
        }
    }

    #[test]
    fn convolution_matches_direct() {
        let a = [1.0, 2.0, 3.0];
        let b = [0.5, -1.0];
        let c = fft_convolve(&a, &b);
        let expect = [0.5, 0.0, -0.5, -3.0];
        for (x, y) in c.iter().zip(expect) {
            assert!((x - y).abs() < 1e-12);
        }
    }
}
