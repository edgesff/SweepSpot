//! 2D rigid-wall Helmholtz eigensolver on a trapezoidal or symmetric-gable room cross-section.
//!
//! When a rectangular-footprint room has a ceiling whose height varies along **one** horizontal
//! axis (mono-pitch / slanted, or symmetric gable / cathedral), the 3D Helmholtz equation
//! separates into:
//!
//! ```text
//!   ψ_{n, m}(w, u, z) = cos(n π w / L_w) · φ_m(u, z),   k² = (n π / L_w)² + k²_{2D, m}
//! ```
//!
//! where `w` is the horizontal axis along which the ceiling height is constant, `u ∈ [0, L_u]`
//! is the axis along which the ceiling slopes, and `z ∈ [0, h(u)]`.
//!
//! Each 2D cross-section is solved once (and cached) by mapped Legendre-polynomial Rayleigh–Ritz
//! on `(ξ, η) ∈ [-1, 1]²`, with natural Neumann boundary conditions (`∂φ/∂n = 0`) on all
//! physical boundaries. A symmetric gable roof splits cleanly by reflection symmetry about the
//! ridge `u = L_u / 2` into even (Neumann on ridge) and odd (Dirichlet `φ = 0` on ridge) modes
//! on the smooth half-trapezoid `[0, L_u / 2]`, avoiding any kink error at the ridge.

use std::f64::consts::PI;
use std::sync::{Arc, Mutex, OnceLock};

/// Upper bound on the 2D polynomial basis size so solve time stays interactive even for huge
/// rooms or high cutoff frequencies.
const MAX_BASIS: usize = 300;

/// One 2D cross-section eigenmode `φ_m(u, z)`, normalised so `(1/A) ∬ φ² du dz = 1` over the full
/// cross-section (matching the rectangular-box normalisation where the constant mode is `1`).
#[derive(Clone, Debug)]
pub(crate) struct Mode2D {
    /// Squared 2D wavenumber `k²_{2D}` (1/m²).
    pub(crate) k2: f64,
    /// True for antisymmetric (odd) gable modes (`φ(L_u - u, z) = -φ(u, z)`).
    pub(crate) is_odd: bool,
    /// Expansion coefficients in the even (or odd) polynomial basis, scaled so
    /// `(1 / area) ∬ φ² du dz = 1`.
    coeffs: Vec<f64>,
    /// Boundary-to-area ratio `γ = (∮_{∂Ω} φ² ds) / (∬_Ω φ² dA)` (1/m), excluding any internal
    /// symmetry plane; used for per-mode boundary damping (Morse & Ingard, §9.5).
    pub(crate) gamma: f64,
    /// Share of modal gradient energy along `u` vs total (`∬ φ_u² / ∬ |∇φ|²`, in `0..=1`).
    /// Near 1 = mostly horizontal (`u`) mode, near 0 = mostly vertical (`z`) mode, in between =
    /// coupled sloped mode.
    pub(crate) u_energy_frac: f64,
    /// Approximate maximum `|φ_m(u, z)|` over the cross-section (for normalising `at_seat` to `0..=1`).
    pub(crate) max_abs: f64,
}

/// Solved 2D cross-section modes up to `f_max`.
#[derive(Clone, Debug)]
pub(crate) struct CrossSection2D {
    /// Full span `L_u` along the sloped axis, m.
    pub(crate) span: f64,
    /// Height at `u = 0` (and `u = L_u` for gable), m.
    pub(crate) h0: f64,
    /// Height at `u = L_u` (mono-pitch) or at the centred ridge `u = L_u / 2` (gable), m.
    pub(crate) h1: f64,
    /// True for symmetric gable; false for single-slope trapezoid.
    pub(crate) is_gable: bool,
    even_pairs: Vec<(usize, usize)>,
    even_p_max: usize,
    even_q_max: usize,
    odd_pairs: Vec<(usize, usize)>,
    odd_p_max: usize,
    odd_q_max: usize,
    pub(crate) modes: Vec<Mode2D>,
}

impl CrossSection2D {
    /// Solve (or fetch from cache) all 2D modes of a single-slope trapezoid (`u ∈ [0, span]`,
    /// height `h0` at `u = 0` to `h1` at `u = span`) or symmetric gable (`h0` at walls, `h1` at
    /// `u = span / 2`) with frequency `<= f_max`.
    pub(crate) fn solve_cached(span: f64, h0: f64, h1: f64, is_gable: bool, f_max: f64, c: f64) -> Arc<Self> {
        let key = CacheKey {
            span: span.to_bits(),
            h0: h0.to_bits(),
            h1: h1.to_bits(),
            is_gable,
            f_max: f_max.to_bits(),
            c: c.to_bits(),
        };
        type CacheEntry = (CacheKey, Arc<CrossSection2D>);
        static CACHE: OnceLock<Mutex<Vec<CacheEntry>>> = OnceLock::new();
        let cache = CACHE.get_or_init(|| Mutex::new(Vec::new()));
        if let Ok(guard) = cache.lock() {
            if let Some((_, hit)) = guard.iter().find(|(k, _)| *k == key) {
                return Arc::clone(hit);
            }
        }
        let solved = Arc::new(Self::solve(span, h0, h1, is_gable, f_max, c));
        if let Ok(mut guard) = cache.lock() {
            if !guard.iter().any(|(k, _)| *k == key) {
                if guard.len() >= 24 {
                    guard.remove(0);
                }
                guard.push((key, Arc::clone(&solved)));
            }
        }
        solved
    }

    fn solve(span: f64, h0: f64, h1: f64, is_gable: bool, f_max: f64, c: f64) -> Self {
        let span = span.max(0.1);
        let h0 = h0.max(0.1);
        let h1 = h1.max(0.1);
        let area = span * 0.5 * (h0 + h1);
        let k_max = 2.0 * PI * f_max.max(1.0) / c.max(1.0);
        let k_max_sq = k_max * k_max * (1.0 + 1e-6);

        let trap_len = if is_gable { 0.5 * span } else { span };
        let h_max = h0.max(h1);

        // Choose Legendre polynomial orders with spectral headroom for eigenvalues up to f_max.
        let (mut p_ord, mut q_ord) = basis_orders(trap_len, h_max, f_max, c);
        // Apply elliptic truncation `(p/P)^2 + (q/Q)^2 <= 1.05` and cap total DOFs at MAX_BASIS.
        let mut even_pairs = elliptic_pairs(p_ord, q_ord);
        while even_pairs.len() > MAX_BASIS && (p_ord > 4 || q_ord > 4) {
            if p_ord >= q_ord && p_ord > 4 {
                p_ord -= 1;
            } else if q_ord > 4 {
                q_ord -= 1;
            }
            even_pairs = elliptic_pairs(p_ord, q_ord);
        }

        let mut modes = solve_trapezoid(trap_len, h0, h1, area, is_gable, false, &even_pairs, k_max_sq);

        let (odd_pairs, odd_p_max, odd_q_max) = if is_gable {
            let pairs = even_pairs.clone();
            let odd = solve_trapezoid(trap_len, h0, h1, area, true, true, &pairs, k_max_sq);
            modes.extend(odd);
            let pm = pairs.iter().map(|&(p, _)| p + 1).max().unwrap_or(1);
            let qm = pairs.iter().map(|&(_, q)| q).max().unwrap_or(0);
            (pairs, pm, qm)
        } else {
            (Vec::new(), 0, 0)
        };

        modes.sort_by(|a, b| a.k2.total_cmp(&b.k2));

        let even_p_max = even_pairs.iter().map(|&(p, _)| p).max().unwrap_or(0);
        let even_q_max = even_pairs.iter().map(|&(_, q)| q).max().unwrap_or(0);

        let mut cs =
            Self { span, h0, h1, is_gable, even_pairs, even_p_max, even_q_max, odd_pairs, odd_p_max, odd_q_max, modes };
        // Estimate each mode's peak |φ| on a coarse grid covering the half/full cross-section
        // (including boundaries where Neumann modes peak).
        let mut peaks = vec![1e-6_f64; cs.modes.len()];
        let mut vals = vec![0.0; cs.modes.len()];
        let nu = 16usize;
        let nz = 10usize;
        let u_lim = if is_gable { 0.5 * span } else { span };
        for iu in 0..=nu {
            let t = iu as f64 / nu as f64;
            let u = t * u_lim;
            let h = h0 + (h1 - h0) * t;
            for iz in 0..=nz {
                let z = (iz as f64 / nz as f64) * h;
                cs.eval_into(u, z, &mut vals);
                for (pk, &v) in peaks.iter_mut().zip(&vals) {
                    *pk = pk.max(v.abs());
                }
            }
        }
        for (m, pk) in cs.modes.iter_mut().zip(peaks) {
            m.max_abs = pk;
        }
        cs
    }

    /// Evaluate every 2D mode `φ_m(u, z)` at `(u, z)` into `out` (`out.len() == self.modes.len()`).
    pub(crate) fn eval_into(&self, u: f64, z: f64, out: &mut [f64]) {
        debug_assert_eq!(out.len(), self.modes.len());
        let u_clamped = u.clamp(0.0, self.span);
        let (xi, h, mirrored) = if self.is_gable {
            let half = 0.5 * self.span;
            if u_clamped <= half {
                let t = u_clamped / half;
                (2.0 * t - 1.0, self.h0 + (self.h1 - self.h0) * t, false)
            } else {
                let t = (self.span - u_clamped) / half;
                (2.0 * t - 1.0, self.h0 + (self.h1 - self.h0) * t, true)
            }
        } else {
            let t = u_clamped / self.span;
            (2.0 * t - 1.0, self.h0 + (self.h1 - self.h0) * t, false)
        };
        let eta = (2.0 * z / h.max(1e-6) - 1.0).clamp(-1.0, 1.0);

        let p_need = self.even_p_max.max(self.odd_p_max);
        let q_need = self.even_q_max.max(self.odd_q_max);
        let mut p_xi = vec![0.0; p_need + 1];
        let mut p_eta = vec![0.0; q_need + 1];
        legendre_values(xi, &mut p_xi);
        legendre_values(eta, &mut p_eta);

        let even_vals: Vec<f64> = self.even_pairs.iter().map(|&(p, q)| p_xi[p] * p_eta[q]).collect();
        let odd_vals: Vec<f64> = if self.is_gable {
            self.odd_pairs.iter().map(|&(p, q)| (p_xi[p + 1] - 1.0) * p_eta[q]).collect()
        } else {
            Vec::new()
        };

        for (dst, m) in out.iter_mut().zip(&self.modes) {
            let (vals, sign) =
                if m.is_odd { (&odd_vals, if mirrored { -1.0 } else { 1.0 }) } else { (&even_vals, 1.0) };
            let mut sum = 0.0;
            for (&c, &b) in m.coeffs.iter().zip(vals) {
                sum += c * b;
            }
            *dst = sign * sum;
        }
    }

    /// Evaluate every 2D mode at `(u, z)` and return them as a `Vec<f64>`.
    pub(crate) fn eval(&self, u: f64, z: f64) -> Vec<f64> {
        let mut out = vec![0.0; self.modes.len()];
        self.eval_into(u, z, &mut out);
        out
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct CacheKey {
    span: u64,
    h0: u64,
    h1: u64,
    is_gable: bool,
    f_max: u64,
    c: u64,
}

/// Choose Legendre polynomial orders `(P, Q)` along `(u, z)` for a trapezoid of span `lu` and
/// max height `h_max` so all modes up to `f_max` converge accurately.
fn basis_orders(lu: f64, h_max: f64, f_max: f64, c: f64) -> (usize, usize) {
    let nu = 2.0 * f_max * lu / c;
    let nz = 2.0 * f_max * h_max / c;
    // Legendre polynomials of degree N resolve ~2N/π half-wavelengths; 1.65 + 5 gives spectral
    // accuracy (< 0.05% frequency error) for every mode below f_max.
    let p = (1.65 * nu + 5.0).ceil() as usize;
    let q = (1.65 * nz + 5.0).ceil() as usize;
    (p.clamp(6, 36), q.clamp(5, 24))
}

/// Elliptic-truncated index pairs `(p, q)` with `p < p_ord`, `q < q_ord`.
fn elliptic_pairs(p_ord: usize, q_ord: usize) -> Vec<(usize, usize)> {
    let pf = (p_ord.saturating_sub(1)).max(1) as f64;
    let qf = (q_ord.saturating_sub(1)).max(1) as f64;
    let mut pairs = Vec::with_capacity(p_ord * q_ord);
    for p in 0..p_ord {
        let rp = p as f64 / pf;
        for q in 0..q_ord {
            let rq = q as f64 / qf;
            if rp * rp + rq * rq <= 1.05 {
                pairs.push((p, q));
            }
        }
    }
    pairs
}

/// Evaluate Legendre polynomials `P_0(x)..=P_{n-1}(x)` via the three-term recurrence.
#[inline]
pub(crate) fn legendre_values(x: f64, out: &mut [f64]) {
    if out.is_empty() {
        return;
    }
    out[0] = 1.0;
    if out.len() == 1 {
        return;
    }
    out[1] = x;
    for k in 2..out.len() {
        let kf = k as f64;
        out[k] = ((2.0 * kf - 1.0) * x * out[k - 1] - (kf - 1.0) * out[k - 2]) / kf;
    }
}

/// Evaluate Legendre polynomials and their derivatives `P_k(x), P'_k(x)` for `0..n`.
pub(crate) fn legendre_val_deriv(x: f64, p: &mut [f64], dp: &mut [f64]) {
    legendre_values(x, p);
    if dp.is_empty() {
        return;
    }
    dp[0] = 0.0;
    if dp.len() == 1 {
        return;
    }
    dp[1] = 1.0;
    for k in 2..dp.len() {
        dp[k] = dp[k - 2] + (2 * k - 1) as f64 * p[k - 1];
    }
}

/// `n`-point Gauss–Legendre quadrature nodes and weights on `[-1, 1]`.
pub(crate) fn gauss_legendre(n: usize) -> (Vec<f64>, Vec<f64>) {
    let mut xs = vec![0.0; n];
    let mut ws = vec![0.0; n];
    let m = n.div_ceil(2);
    for i in 0..m {
        let mut x = (PI * (i as f64 + 0.75) / (n as f64 + 0.5)).cos();
        for _ in 0..20 {
            let (mut p0, mut p1) = (1.0, x);
            for k in 2..=n {
                let kf = k as f64;
                let pk = ((2.0 * kf - 1.0) * x * p1 - (kf - 1.0) * p0) / kf;
                p0 = p1;
                p1 = pk;
            }
            let dp = n as f64 * (x * p1 - p0) / (x * x - 1.0);
            let dx = p1 / dp;
            x -= dx;
            if dx.abs() < 1e-15 {
                break;
            }
        }
        let (mut p0, mut p1) = (1.0, x);
        for k in 2..=n {
            let kf = k as f64;
            let pk = ((2.0 * kf - 1.0) * x * p1 - (kf - 1.0) * p0) / kf;
            p0 = p1;
            p1 = pk;
        }
        let dp = n as f64 * (x * p1 - p0) / (x * x - 1.0);
        let w = 2.0 / ((1.0 - x * x) * dp * dp);
        xs[i] = -x;
        xs[n - 1 - i] = x;
        ws[i] = w;
        ws[n - 1 - i] = w;
    }
    (xs, ws)
}

/// Assemble and solve the Rayleigh–Ritz eigenproblem on one trapezoid `[0, lu] × [0, h(u)]`.
///
/// When `is_odd` is true, enforces `φ = 0` at `ξ = +1` (the gable symmetry plane) using the
/// shifted basis `U_p(ξ) = P_{p+1}(ξ) - 1`.
#[allow(clippy::too_many_arguments)]
fn solve_trapezoid(
    lu: f64,
    h0: f64,
    h1: f64,
    full_area: f64,
    is_gable: bool,
    is_odd: bool,
    pairs: &[(usize, usize)],
    k_max_sq: f64,
) -> Vec<Mode2D> {
    let n = pairs.len();
    if n == 0 {
        return Vec::new();
    }
    let p_count = pairs.iter().map(|&(p, _)| p).max().unwrap_or(0) + 1;
    let q_count = pairs.iter().map(|&(_, q)| q).max().unwrap_or(0) + 1;
    let p_deg = if is_odd { p_count + 1 } else { p_count };

    let h_mid = 0.5 * (h0 + h1);
    let h_half_diff = 0.5 * (h1 - h0);
    let slope = (h1 - h0) / lu;

    // 1D Gauss–Legendre quadrature along ξ and η.
    let g_xi = (p_deg + 10).max(24);
    let g_eta = (q_count + 6).max(16);
    let (xi_pts, xi_wts) = gauss_legendre(g_xi);
    let (eta_pts, eta_wts) = gauss_legendre(g_eta);

    let mut a_xi = vec![0.0; p_count * p_count];
    let mut b_xi = vec![0.0; p_count * p_count];
    let mut c_xi = vec![0.0; p_count * p_count];
    let mut d_xi = vec![0.0; p_count * p_count];
    let mut u_edge = vec![0.0; p_count * p_count]; // ∫ U_p U_{p'} dξ (for floor/ceiling perimeter)

    let mut p_buf = vec![0.0; p_deg];
    let mut dp_buf = vec![0.0; p_deg];
    for (&xi, &w) in xi_pts.iter().zip(&xi_wts) {
        legendre_val_deriv(xi, &mut p_buf, &mut dp_buf);
        let h = (h_mid + h_half_diff * xi).max(1e-6);
        let inv_h = 1.0 / h;
        for i in 0..p_count {
            let (ui, dui) = if is_odd { (p_buf[i + 1] - 1.0, dp_buf[i + 1]) } else { (p_buf[i], dp_buf[i]) };
            for j in 0..p_count {
                let (uj, duj) = if is_odd { (p_buf[j + 1] - 1.0, dp_buf[j + 1]) } else { (p_buf[j], dp_buf[j]) };
                let idx = i * p_count + j;
                a_xi[idx] += w * ui * uj * h;
                b_xi[idx] += w * dui * duj * h;
                c_xi[idx] += w * dui * uj;
                d_xi[idx] += w * ui * uj * inv_h;
                u_edge[idx] += w * ui * uj;
            }
        }
    }

    let mut a_eta = vec![0.0; q_count * q_count];
    let mut c_eta = vec![0.0; q_count * q_count];
    let mut e_eta = vec![0.0; q_count * q_count];
    let mut e_eta_u = vec![0.0; q_count * q_count]; // only the s²(1+η)² part (for u_energy_frac)

    let mut q_buf = vec![0.0; q_count];
    let mut dq_buf = vec![0.0; q_count];
    for (&eta, &w) in eta_pts.iter().zip(&eta_wts) {
        legendre_val_deriv(eta, &mut q_buf, &mut dq_buf);
        let one_p = 1.0 + eta;
        let s2_term = slope * slope * one_p * one_p;
        for i in 0..q_count {
            let (vi, dvi) = (q_buf[i], dq_buf[i]);
            for j in 0..q_count {
                let (vj, dvj) = (q_buf[j], dq_buf[j]);
                let idx = i * q_count + j;
                a_eta[idx] += w * vi * vj;
                c_eta[idx] += w * vi * dvj * one_p;
                e_eta[idx] += w * dvi * dvj * (s2_term + 4.0);
                e_eta_u[idx] += w * dvi * dvj * s2_term;
            }
        }
    }

    // Assemble symmetric mass M, stiffness K, and horizontal-gradient stiffness K_u.
    let mut m_mat = vec![0.0; n * n];
    let mut k_mat = vec![0.0; n * n];
    let mut ku_mat = vec![0.0; n * n];
    for a in 0..n {
        let (pa, qa) = pairs[a];
        for b in a..n {
            let (pb, qb) = pairs[b];
            let xi_ab = pa * p_count + pb;
            let xi_ba = pb * p_count + pa;
            let et_ab = qa * q_count + qb;
            let et_ba = qb * q_count + qa;

            let m_val = 0.25 * lu * a_xi[xi_ab] * a_eta[et_ab];
            let cross = -0.5 * slope * (c_xi[xi_ab] * c_eta[et_ab] + c_xi[xi_ba] * c_eta[et_ba]);
            let ku_val = (1.0 / lu) * b_xi[xi_ab] * a_eta[et_ab] + cross + 0.25 * lu * d_xi[xi_ab] * e_eta_u[et_ab];
            let k_val = (1.0 / lu) * b_xi[xi_ab] * a_eta[et_ab] + cross + 0.25 * lu * d_xi[xi_ab] * e_eta[et_ab];

            m_mat[a * n + b] = m_val;
            m_mat[b * n + a] = m_val;
            k_mat[a * n + b] = k_val;
            k_mat[b * n + a] = k_val;
            ku_mat[a * n + b] = ku_val;
            ku_mat[b * n + a] = ku_val;
        }
    }

    let (eigvals, eigvecs) = solve_gen_sym_eig(&k_mat, &m_mat, n);

    // Precompute basis values at the 4 edges for exact boundary perimeter integrals γ = ∮ φ² ds.
    let mut p_m1 = vec![0.0; p_deg];
    let mut p_p1 = vec![0.0; p_deg];
    legendre_values(-1.0, &mut p_m1);
    legendre_values(1.0, &mut p_p1);
    let mut q_m1 = vec![0.0; q_count];
    let mut q_p1 = vec![0.0; q_count];
    legendre_values(-1.0, &mut q_m1);
    legendre_values(1.0, &mut q_p1);

    let ceil_len = lu.hypot(h1 - h0);
    // Scale from unit-L2-on-trapezoid eigenvector v (vᵀ M_trap v = 1) to full-area normalisation:
    // - mono-pitch: trap IS the full cross-section → (1/A) ∬ (√A v)² = 1, so scale = √A.
    // - gable: full area = 2 * trap area, ∬_full (v/√2)² = 1, so (1/A) ∬_full (√(A/2) v)² = 1!
    let area_scale = if is_gable { (0.5 * full_area).sqrt() } else { full_area.sqrt() };

    let mut out = Vec::new();
    for (idx, &lam) in eigvals.iter().enumerate() {
        let k2 = if lam < 1e-10 { 0.0 } else { lam };
        if k2 > k_max_sq {
            break;
        }
        let v = &eigvecs[idx * n..(idx + 1) * n];

        // Compute boundary integral γ = ∮_{physical walls} φ_trap² ds (see module docs: for gable
        // the factor of 2 for both halves cancels the 1/2 from normalising on the full domain).
        let mut floor_c = vec![0.0; p_count];
        let mut ceil_c = vec![0.0; p_count];
        let mut wall0_c = vec![0.0; q_count];
        let mut wall1_c = vec![0.0; q_count];
        for (a, &(p, q)) in pairs.iter().enumerate() {
            let va = v[a];
            floor_c[p] += va * q_m1[q];
            ceil_c[p] += va * q_p1[q];
            let u0 = if is_odd { p_m1[p + 1] - 1.0 } else { p_m1[p] };
            wall0_c[q] += va * u0;
            if !is_gable {
                wall1_c[q] += va * p_p1[p];
            }
        }
        let quad_form = |vec: &[f64], mat: &[f64], dim: usize| -> f64 {
            let mut s = 0.0;
            for i in 0..dim {
                let vi = vec[i];
                if vi == 0.0 {
                    continue;
                }
                let row = &mat[i * dim..(i + 1) * dim];
                for j in 0..dim {
                    s += vi * vec[j] * row[j];
                }
            }
            s.max(0.0)
        };
        let int_floor = 0.5 * lu * quad_form(&floor_c, &u_edge, p_count);
        let int_ceil = 0.5 * ceil_len * quad_form(&ceil_c, &u_edge, p_count);
        let int_wall0 = 0.5 * h0 * quad_form(&wall0_c, &a_eta, q_count);
        let int_wall1 = if is_gable { 0.0 } else { 0.5 * h1 * quad_form(&wall1_c, &a_eta, q_count) };
        let gamma = int_floor + int_ceil + int_wall0 + int_wall1;

        // Horizontal gradient energy share: vᵀ K_u v / k².
        let u_energy_frac = if k2 > 1e-8 {
            let ku = quad_form(v, &ku_mat, n);
            (ku / k2).clamp(0.0, 1.0)
        } else {
            0.0
        };

        // Deterministic sign: make the first non-trivial coefficient positive.
        let sign = v.iter().find(|&&c| c.abs() > 1e-6).map_or(1.0, |&c| if c < 0.0 { -1.0 } else { 1.0 });
        let coeffs: Vec<f64> = v.iter().map(|&c| sign * area_scale * c).collect();

        out.push(Mode2D { k2, is_odd, coeffs, gamma, u_energy_frac, max_abs: 1.0 });
    }
    out
}

/// Solve the generalized symmetric eigenvalue problem `K v = λ M v` (`M` symmetric positive
/// definite), returning `(eigenvalues, eigenvectors)` sorted ascending by eigenvalue, where
/// eigenvector `k` lives at `eigvecs[k * n..(k + 1) * n]` and satisfies `vᵀ M v = 1`.
pub(crate) fn solve_gen_sym_eig(k: &[f64], m: &[f64], n: usize) -> (Vec<f64>, Vec<f64>) {
    // 1. Cholesky factorisation M = L Lᵀ (lower triangular L, row-major).
    let mut l = vec![0.0; n * n];
    for i in 0..n {
        for j in 0..=i {
            let mut sum = m[i * n + j];
            for r in 0..j {
                sum -= l[i * n + r] * l[j * n + r];
            }
            if i == j {
                l[i * n + j] = sum.max(1e-15).sqrt();
            } else {
                l[i * n + j] = sum / l[j * n + j];
            }
        }
    }

    // 2. Transform to standard symmetric problem A = L⁻¹ K L⁻ᵀ.
    // First solve L Y = K (Y[i, j] = (L⁻¹ K)[i, j]).
    let mut y = vec![0.0; n * n];
    for j in 0..n {
        for i in 0..n {
            let mut sum = k[i * n + j];
            for r in 0..i {
                sum -= l[i * n + r] * y[r * n + j];
            }
            y[i * n + j] = sum / l[i * n + i];
        }
    }
    // Next solve L Aᵀ = Yᵀ, i.e. for each row i of A: L a_i = y_i.
    let mut a = vec![0.0; n * n];
    for i in 0..n {
        for j in 0..n {
            let mut sum = y[i * n + j];
            for r in 0..j {
                sum -= l[j * n + r] * a[i * n + r];
            }
            a[i * n + j] = sum / l[j * n + j];
        }
    }
    // Symmetrise to cancel floating-point drift.
    for i in 0..n {
        for j in (i + 1)..n {
            let avg = 0.5 * (a[i * n + j] + a[j * n + i]);
            a[i * n + j] = avg;
            a[j * n + i] = avg;
        }
    }

    // 3. Householder tridiagonalisation (EISPACK tred2): A = Z T Zᵀ.
    let mut d = vec![0.0; n];
    let mut e = vec![0.0; n];
    tred2(&mut a, n, &mut d, &mut e);

    // 4. Implicit QL diagonalisation with Wilkinson shift (EISPACK tql2).
    tql2(&mut d, &mut e, &mut a, n);

    // 5. Sort eigenpairs ascending and back-transform v = L⁻ᵀ z.
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|&i, &j| d[i].total_cmp(&d[j]));

    let mut eigvals = Vec::with_capacity(n);
    let mut eigvecs = vec![0.0; n * n];
    for (out_idx, &col) in order.iter().enumerate() {
        eigvals.push(d[col]);
        let dst = &mut eigvecs[out_idx * n..(out_idx + 1) * n];
        // Solve Lᵀ v = z_col.
        for i in (0..n).rev() {
            let mut sum = a[i * n + col];
            for r in (i + 1)..n {
                sum -= l[r * n + i] * dst[r];
            }
            dst[i] = sum / l[i * n + i];
        }
    }
    (eigvals, eigvecs)
}

/// Householder reduction of a real symmetric `n × n` matrix `z` (overwritten with orthogonal
/// transformation matrix) to tridiagonal form `(d, e)`.
fn tred2(z: &mut [f64], n: usize, d: &mut [f64], e: &mut [f64]) {
    for j in 0..n {
        d[j] = z[(n - 1) * n + j];
    }
    for i in (1..n).rev() {
        let scale: f64 = d[..i].iter().map(|v| v.abs()).sum();
        let mut h = 0.0;
        if scale == 0.0 {
            e[i] = d[i - 1];
            for j in 0..i {
                d[j] = z[(i - 1) * n + j];
                z[i * n + j] = 0.0;
                z[j * n + i] = 0.0;
            }
        } else {
            for dk in &mut d[..i] {
                *dk /= scale;
                h += *dk * *dk;
            }
            let f = d[i - 1];
            let g = if f > 0.0 { -h.sqrt() } else { h.sqrt() };
            e[i] = scale * g;
            h -= f * g;
            d[i - 1] = f - g;
            e[..i].fill(0.0);
            for j in 0..i {
                let dj = d[j];
                z[j * n + i] = dj;
                let mut g = e[j] + z[j * n + j] * dj;
                for k in (j + 1)..i {
                    g += z[k * n + j] * d[k];
                    e[k] += z[k * n + j] * dj;
                }
                e[j] = g;
            }
            let mut f = 0.0;
            for j in 0..i {
                e[j] /= h;
                f += e[j] * d[j];
            }
            let hh = f / (h + h);
            for j in 0..i {
                e[j] -= hh * d[j];
            }
            for j in 0..i {
                let f = d[j];
                let g = e[j];
                for k in j..i {
                    z[k * n + j] -= f * e[k] + g * d[k];
                }
                d[j] = z[(i - 1) * n + j];
                z[i * n + j] = 0.0;
            }
        }
        d[i] = h;
    }
    for i in 0..(n.saturating_sub(1)) {
        z[(n - 1) * n + i] = z[i * n + i];
        z[i * n + i] = 1.0;
        let h = d[i + 1];
        if h != 0.0 {
            for k in 0..=i {
                d[k] = z[k * n + (i + 1)] / h;
            }
            for j in 0..=i {
                let mut g = 0.0;
                for k in 0..=i {
                    g += z[k * n + (i + 1)] * z[k * n + j];
                }
                for k in 0..=i {
                    z[k * n + j] -= g * d[k];
                }
            }
        }
        for k in 0..=i {
            z[k * n + (i + 1)] = 0.0;
        }
    }
    for j in 0..n {
        d[j] = z[(n - 1) * n + j];
        z[(n - 1) * n + j] = 0.0;
    }
    if n > 0 {
        z[(n - 1) * n + (n - 1)] = 1.0;
        e[0] = 0.0;
    }
}

/// Implicit QL diagonalisation of a symmetric tridiagonal matrix `(d, e)`, accumulating
/// eigenvectors in the columns of `z`.
pub(crate) fn tql2(d: &mut [f64], e: &mut [f64], z: &mut [f64], n: usize) {
    if n <= 1 {
        return;
    }
    for i in 1..n {
        e[i - 1] = e[i];
    }
    e[n - 1] = 0.0;

    let mut f = 0.0_f64;
    let mut tst1 = 0.0_f64;
    let eps = f64::EPSILON;

    for l in 0..n {
        tst1 = tst1.max(d[l].abs() + e[l].abs());
        let mut m = l;
        while m < n {
            if e[m].abs() <= eps * tst1 {
                break;
            }
            m += 1;
        }
        if m > l {
            let mut iter = 0;
            loop {
                iter += 1;
                if iter > 60 {
                    break;
                }
                let mut g = d[l];
                let mut p = (d[l + 1] - g) / (2.0 * e[l]);
                let mut r = p.hypot(1.0);
                if p < 0.0 {
                    r = -r;
                }
                d[l] = e[l] / (p + r);
                d[l + 1] = e[l] * (p + r);
                let dl1 = d[l + 1];
                let mut h = g - d[l];
                for dk in &mut d[(l + 2)..n] {
                    *dk -= h;
                }
                f += h;

                p = d[m];
                let mut c = 1.0;
                let mut c2 = c;
                let mut c3 = c;
                let el1 = e[l + 1];
                let mut s = 0.0;
                let mut s2 = 0.0;
                for i in (l..m).rev() {
                    c3 = c2;
                    c2 = c;
                    s2 = s;
                    g = c * e[i];
                    h = c * p;
                    r = p.hypot(e[i]);
                    e[i + 1] = s * r;
                    s = e[i] / r;
                    c = p / r;
                    p = c * d[i] - s * g;
                    d[i + 1] = h + s * (c * g + s * d[i]);
                    for k in 0..n {
                        let a = z[k * n + (i + 1)];
                        let b = z[k * n + i];
                        z[k * n + (i + 1)] = s * b + c * a;
                        z[k * n + i] = c * b - s * a;
                    }
                }
                p = -s * s2 * c3 * el1 * e[l] / dl1;
                e[l] = s * p;
                d[l] = c * p;
                if e[l].abs() <= eps * tst1 {
                    break;
                }
            }
        }
        d[l] += f;
        e[l] = 0.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flat_trapezoid_matches_exact_rectangle_modes_and_damping() {
        let (l, h, c) = (5.0, 2.5, 343.0);
        let cs = CrossSection2D::solve(l, h, h, false, 320.0, c);
        // Build exact rectangular 2D modes up to 320 Hz.
        let mut exact = Vec::new();
        for ny in 0..=20u32 {
            for nz in 0..=20u32 {
                let ky = ny as f64 * PI / l;
                let kz = nz as f64 * PI / h;
                let k2 = ky * ky + kz * kz;
                let f = c / (2.0 * PI) * k2.sqrt();
                if f <= 320.0 {
                    let gamma = 2.0 * (if ny > 0 { 2.0 } else { 1.0 } / l + if nz > 0 { 2.0 } else { 1.0 } / h);
                    exact.push((f, k2, gamma));
                }
            }
        }
        exact.sort_by(|a, b| a.0.total_cmp(&b.0));
        assert_eq!(cs.modes.len(), exact.len(), "mode count mismatch");
        for (m, &(f_ex, _, g_ex)) in cs.modes.iter().zip(&exact) {
            let f_num = c / (2.0 * PI) * m.k2.sqrt();
            if f_ex > 1.0 {
                assert!(((f_num - f_ex) / f_ex).abs() < 5e-4, "freq mismatch: num={f_num:.4} exact={f_ex:.4}");
            } else {
                assert!(f_num < 1e-4);
            }
            // Non-degenerate modes match exact boundary perimeter integral γ.
            let deg = exact.iter().filter(|e| (e.0 - f_ex).abs() < 0.05).count();
            if deg == 1 {
                assert!(
                    (m.gamma - g_ex).abs() < 1e-3,
                    "gamma mismatch at {f_ex:.1} Hz: num={:.4} exact={g_ex:.4}",
                    m.gamma
                );
            }
        }
    }

    #[test]
    fn flat_gable_matches_exact_rectangle_modes() {
        let (l, h, c) = (5.0, 2.5, 343.0);
        let cs = CrossSection2D::solve(l, h, h, true, 300.0, c);
        let mut exact = Vec::new();
        for ny in 0..=20u32 {
            for nz in 0..=20u32 {
                let ky = ny as f64 * PI / l;
                let kz = nz as f64 * PI / h;
                let f = c / (2.0 * PI) * (ky * ky + kz * kz).sqrt();
                if f <= 300.0 {
                    exact.push(f);
                }
            }
        }
        exact.sort_by(|a, b| a.total_cmp(b));
        assert_eq!(cs.modes.len(), exact.len(), "gable mode count mismatch");
        for (m, &f_ex) in cs.modes.iter().zip(&exact) {
            let f_num = c / (2.0 * PI) * m.k2.sqrt();
            if f_ex > 1.0 {
                assert!(((f_num - f_ex) / f_ex).abs() < 5e-4, "gable freq mismatch: num={f_num:.4} exact={f_ex:.4}");
            }
        }
    }

    #[test]
    fn slanted_modes_satisfy_helmholtz_pde_and_neumann_ceiling_bc() {
        let (l, h0, h1, c) = (5.0, 1.8, 3.2, 343.0);
        let cs = CrossSection2D::solve(l, h0, h1, false, 200.0, c);
        assert!(cs.modes.len() > 15);
        // Check interior PDE (-∇²φ = k²φ) by central finite differences on the first 10 modes.
        let (u, z, eps) = (2.3, 1.1, 1e-4);
        let c0 = cs.eval(u, z);
        let up = cs.eval(u + eps, z);
        let um = cs.eval(u - eps, z);
        let zp = cs.eval(u, z + eps);
        let zm = cs.eval(u, z - eps);
        for i in 1..10.min(cs.modes.len()) {
            let lap = (up[i] - 2.0 * c0[i] + um[i]) / (eps * eps) + (zp[i] - 2.0 * c0[i] + zm[i]) / (eps * eps);
            let expected = -cs.modes[i].k2 * c0[i];
            assert!(
                (lap - expected).abs() < 0.02 * (cs.modes[i].k2 + 1.0),
                "mode {i}: lap={lap:.4} expected={expected:.4}"
            );
        }
        // Check Neumann BC on the slanted ceiling: ∂φ/∂n = (-s φ_u + φ_z) / √(1+s²) ≈ 0.
        let s = (h1 - h0) / l;
        let inv_n = 1.0 / (1.0 + s * s).sqrt();
        let (nu, nz) = (-s * inv_n, inv_n);
        let ub = 2.7;
        let zb = h0 + s * ub;
        let step = 1e-4;
        let pb = cs.eval(ub, zb);
        let pin = cs.eval(ub - step * nu, zb - step * nz);
        let p2 = cs.eval(ub - 2.0 * step * nu, zb - 2.0 * step * nz);
        // Second-order one-sided normal derivative: (-3 f(0) + 4 f(h) - f(2h)) / (2h) ≈ 0.
        for i in 1..8.min(cs.modes.len()) {
            let dnd = (-3.0 * pb[i] + 4.0 * pin[i] - p2[i]) / (2.0 * step);
            let scale = cs.modes[i].k2.sqrt().max(1.0);
            assert!(
                dnd.abs() < 0.08 * scale,
                "mode {i} Neumann BC violation on sloped ceiling: dφ/dn={dnd:.4} (scale {scale:.2})"
            );
        }
    }

    #[test]
    fn gable_modes_are_continuous_and_satisfy_pde_on_both_sides() {
        let (l, h0, h1, c) = (5.0, 1.6, 3.4, 343.0);
        let cs = CrossSection2D::solve(l, h0, h1, true, 180.0, c);
        // Check parity symmetry: even modes equal on mirrored points, odd modes opposite.
        let left = cs.eval(1.2, 1.0);
        let right = cs.eval(l - 1.2, 1.0);
        for (i, m) in cs.modes.iter().enumerate() {
            let want = if m.is_odd { -left[i] } else { left[i] };
            assert!((right[i] - want).abs() < 1e-12, "mode {i} parity");
        }
        // Check PDE on the right half too.
        let (u, z, eps) = (3.6, 1.2, 1e-4);
        let c0 = cs.eval(u, z);
        let up = cs.eval(u + eps, z);
        let um = cs.eval(u - eps, z);
        let zp = cs.eval(u, z + eps);
        let zm = cs.eval(u, z - eps);
        for i in 1..8.min(cs.modes.len()) {
            let lap = (up[i] - 2.0 * c0[i] + um[i]) / (eps * eps) + (zp[i] - 2.0 * c0[i] + zm[i]) / (eps * eps);
            let expected = -cs.modes[i].k2 * c0[i];
            assert!((lap - expected).abs() < 0.02 * (cs.modes[i].k2 + 1.0), "gable mode {i}: {lap} vs {expected}");
        }
    }
}
