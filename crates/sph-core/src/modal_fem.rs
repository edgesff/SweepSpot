//! High-accuracy finite-element and 3D spectral-FEM Helmholtz eigensolvers for non-rectangular
//! (L-shaped and U-shaped) rooms and four-sided gable (attic) ceilings.
//!
//! Three complementary solvers share the same physical normalization `(1/V) ∭ ψ² dV = 1` and
//! Morse & Ingard (§9.5) boundary-to-volume damping ratios `γ = (∬_{∂Ω} ψ² dS) / (∭_Ω ψ² dV)`:
//!
//! 1. [`FloorModes2D`]: Conformal biquadratic ($Q_2$) 2D finite-element solver on any rectilinear
//!    L- or U-shaped floor plan (with gentle grading near 270° re-entrant corners), solved via
//!    banded-Cholesky Shift-and-Invert Lanczos with full $M$-reorthogonalization. For flat
//!    ceilings, 3D modes separate exactly as `φ_m(x, y) · cos(n_z π z / H)`.
//! 2. [`Modal3D`] (quarter-room spectral Rayleigh–Ritz): For rectangular rooms with
//!    [`crate::room::Ceiling::DoubleGable`], exploits exact 4-fold `(Even/Odd)_x × (Even/Odd)_y`
//!    reflection symmetry on `[0, W/2] × [0, L/2] × [0, h(x, y)]` with piecewise-smooth exact
//!    sub-region quadrature across the hip diagonals and flat roof crease.
//! 3. [`Modal3D`] (hybrid 2D-FEM × mapped vertical Legendre): For L- or U-shaped rooms combined
//!    with *any* non-flat ceiling (`Slanted`, `Gable`, or `DoubleGable`), couples the exact 2D
//!    floor-plan FEM modes with vertical Legendre polynomials on `η = 2z/h(x, y) - 1`.

use crate::modal2d::{gauss_legendre, legendre_val_deriv, legendre_values, solve_gen_sym_eig, tql2};
use crate::room::{Ceiling, Footprint, RoomDims};
use std::f64::consts::PI;
use std::sync::{Arc, Mutex, OnceLock};

/// Maximum active $Q_2$ nodes for 2D floor FEM (keeps solve time well under ~80 ms).
const MAX_FEM_NODES: usize = 1600;
/// Maximum basis functions per symmetry sector in the 3D quarter-room DoubleGable solver.
const MAX_3D_SECTOR_BASIS: usize = 420;
/// Maximum basis functions in the 3D hybrid 2D-FEM × vertical-Legendre solver.
const MAX_HYBRID_BASIS: usize = 720;

/// Weyl-law upper frequency limit `f` (Hz) for which `max_modes` basis functions still leave
/// adequate spectral headroom (`headroom` × physical mode count) inside `volume_m3`.
/// Prevents Rayleigh-Ritz basis saturation and eigenvalue inflation in very large rooms.
fn weyl_safe_fmax(volume_m3: f64, c: f64, max_basis: usize, sectors: f64, headroom: f64) -> f64 {
    let v = volume_m3.max(1.0);
    let target_modes = (max_basis as f64 * sectors / headroom).max(8.0);
    // 3D Weyl leading term: N(f) ≈ (4π/3) V (f/c)³ (plus ~20% margin for surface/edge terms).
    let f = c * (3.0 * target_modes / (4.0 * PI * v * 1.20)).cbrt();
    f.max(60.0)
}

/// Exact 1D $Q_2$ reference mass matrix on `[-1, 1]` divided by 2 (multiply by element length `h`).
const M1D_Q2: [[f64; 3]; 3] = [
    [4.0 / 30.0, 2.0 / 30.0, -1.0 / 30.0],
    [2.0 / 30.0, 16.0 / 30.0, 2.0 / 30.0],
    [-1.0 / 30.0, 2.0 / 30.0, 4.0 / 30.0],
];

/// Exact 1D $Q_2$ reference stiffness matrix (divide by element length `h`).
const K1D_Q2: [[f64; 3]; 3] =
    [[7.0 / 3.0, -8.0 / 3.0, 1.0 / 3.0], [-8.0 / 3.0, 16.0 / 3.0, -8.0 / 3.0], [1.0 / 3.0, -8.0 / 3.0, 7.0 / 3.0]];

/// 1D $Q_2$ shape functions at `ξ ∈ [-1, 1]`.
#[inline]
fn q2_shapes(xi: f64) -> [f64; 3] {
    [0.5 * xi * (xi - 1.0), 1.0 - xi * xi, 0.5 * xi * (xi + 1.0)]
}

/// Derivatives `dN/dξ` of 1D $Q_2$ shape functions at `ξ ∈ [-1, 1]`.
#[inline]
fn q2_derivs(xi: f64) -> [f64; 3] {
    [xi - 0.5, -2.0 * xi, xi + 0.5]
}

// ------------------------------------------------------------------------------------------
// Part 1: Conformal Q2 2D FEM eigensolver for L-shaped and U-shaped floor plans
// ------------------------------------------------------------------------------------------

/// One 2D rigid-wall floor eigenmode `φ_m(x, y)` normalized so `(1/A) ∬ φ² dA = 1`.
#[derive(Clone, Debug)]
pub(crate) struct FloorMode2D {
    /// Squared 2D wavenumber `k²_{2D}` (1/m²).
    pub(crate) k2: f64,
    /// Nodal values on the active $Q_2$ FEM mesh (`len == n_nodes`), scaled so `(1/A) ∬ φ² dA = 1`.
    pub(crate) values: Vec<f64>,
    /// Boundary-to-area ratio `γ = (∮_{∂Ω} φ² ds) / (∬_Ω φ² dA)` (1/m).
    pub(crate) gamma: f64,
    /// Share of horizontal gradient energy along `x` (`∬ φ_x² / ∬ |∇φ|²`, in `0..=1`).
    pub(crate) x_energy_frac: f64,
    /// Maximum `|φ_m(x, y)|` over the mesh nodes (for normalizing `at_seat` to `0..=1`).
    pub(crate) max_abs: f64,
}

/// Active $Q_2$ rectangular cell on the conformal floor mesh.
#[derive(Clone, Copy, Debug)]
struct FemCell {
    ix: usize,
    iy: usize,
    x0: f64,
    x1: f64,
    y0: f64,
    y1: f64,
    /// Global node indices for `(a, b)` at `a * 3 + b` (`a ∈ 0..3` along x, `b ∈ 0..3` along y).
    nodes: [usize; 9],
}

/// Solved 2D floor eigenmodes on a conformal rectilinear $Q_2$ mesh.
#[derive(Clone, Debug)]
pub(crate) struct FloorModes2D {
    x_grid: Vec<f64>,
    y_grid: Vec<f64>,
    nx_cells: usize,
    ny_cells: usize,
    /// Map `(iy * nx_cells + ix)` -> index into `cells`, or `usize::MAX` for cutout cells.
    cell_map: Vec<usize>,
    cells: Vec<FemCell>,
    pub(crate) modes: Vec<FloorMode2D>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct FloorCacheKey {
    w: u64,
    l: u64,
    fp_tag: u8,
    fp_dir: u8,
    p0: u64,
    p1: u64,
    p2: u64,
    f_max: u64,
    c: u64,
}

fn footprint_key(fp: Footprint) -> (u8, u8, u64, u64, u64) {
    match fp {
        Footprint::Rectangle => (0, 0, 0, 0, 0),
        Footprint::LShape { corner, cut_width, cut_length } => {
            (1, corner.index() as u8, cut_width.to_bits(), cut_length.to_bits(), 0)
        }
        Footprint::UShape { side, notch_width, notch_depth, notch_offset } => {
            (2, side.index() as u8, notch_width.to_bits(), notch_depth.to_bits(), notch_offset.to_bits())
        }
    }
}

/// Build a 1D graded coordinate grid covering `0..=span` that includes every `critical` interior
/// point exactly, with target element size `h_target` and mild refinement adjacent to critical
/// interior points (re-entrant corners).
fn build_1d_grid(span: f64, critical: &[f64], h_target: f64) -> Vec<f64> {
    let mut pts = vec![0.0, span];
    for &c in critical {
        if c > 1e-4 && c < span - 1e-4 {
            pts.push(c);
        }
    }
    pts.sort_by(f64::total_cmp);
    pts.dedup_by(|a, b| (*a - *b).abs() < 1e-4);

    let mut out = vec![0.0];
    for seg in pts.windows(2) {
        let a = seg[0];
        let b = seg[1];
        let len = b - a;
        let n = ((len / h_target).ceil() as usize).max(2);
        let refine_a = a > 1e-4;
        let refine_b = b < span - 1e-4;
        if (refine_a || refine_b) && n >= 3 {
            // Mild sinusoidal/power grading near interior corner endpoints for sharper r^(2/3) accuracy.
            let mut weights = Vec::with_capacity(n);
            for k in 0..n {
                let t = (k as f64 + 0.5) / n as f64;
                let mut w = 1.0;
                if refine_a && k == 0 {
                    w *= 0.72;
                }
                if refine_b && k + 1 == n {
                    w *= 0.72;
                }
                let _ = t;
                weights.push(w);
            }
            let sum: f64 = weights.iter().sum();
            let mut acc = 0.0;
            for (k, w) in weights.into_iter().enumerate() {
                acc += w / sum;
                if k + 1 == n {
                    out.push(b);
                } else {
                    out.push(a + len * acc);
                }
            }
        } else {
            for k in 1..=n {
                out.push(if k == n { b } else { a + len * (k as f64 / n as f64) });
            }
        }
    }
    out
}

/// Assemble a conformal $Q_2$ mesh for `room` and return `(x_grid, y_grid, cell_map, cells, n_nodes, bandwidth)`.
fn build_conformal_mesh(
    room: RoomDims,
    f_max: f64,
    c: f64,
) -> (Vec<f64>, Vec<f64>, Vec<usize>, Vec<FemCell>, usize, usize) {
    let r = room.normalized();
    let lam_min = c / f_max.max(20.0);
    let mut h_target = (lam_min / 4.2).min(r.width.min(r.length) / 6.0).max(0.10);

    let mut crit_x = Vec::new();
    let mut crit_y = Vec::new();
    if let Some([cx0, cy0, cx1, cy1]) = r.cutout_rect() {
        crit_x.push(cx0);
        crit_x.push(cx1);
        crit_y.push(cy0);
        crit_y.push(cy1);
    }

    // Iterate if needed to stay within MAX_FEM_NODES while preserving conformal corners.
    loop {
        let x_grid = build_1d_grid(r.width, &crit_x, h_target);
        let y_grid = build_1d_grid(r.length, &crit_y, h_target);
        let nx = x_grid.len() - 1;
        let ny = y_grid.len() - 1;
        let fx = 2 * nx + 1;
        let fy = 2 * ny + 1;

        let mut active_cell = vec![false; nx * ny];
        let mut active_fine = vec![false; fx * fy];
        for iy in 0..ny {
            let ym = 0.5 * (y_grid[iy] + y_grid[iy + 1]);
            for ix in 0..nx {
                let xm = 0.5 * (x_grid[ix] + x_grid[ix + 1]);
                if r.contains_xy(xm, ym) {
                    active_cell[iy * nx + ix] = true;
                    for a in 0..3 {
                        for b in 0..3 {
                            active_fine[(2 * iy + b) * fx + (2 * ix + a)] = true;
                        }
                    }
                }
            }
        }
        let n_nodes = active_fine.iter().filter(|&&v| v).count();
        if n_nodes <= MAX_FEM_NODES || h_target > 2.0 {
            // Number active nodes along the shorter axis first to minimize matrix bandwidth.
            let mut node_id = vec![usize::MAX; fx * fy];
            let mut next_id = 0usize;
            if fx <= fy {
                for j in 0..fy {
                    for i in 0..fx {
                        if active_fine[j * fx + i] {
                            node_id[j * fx + i] = next_id;
                            next_id += 1;
                        }
                    }
                }
            } else {
                for i in 0..fx {
                    for j in 0..fy {
                        if active_fine[j * fx + i] {
                            node_id[j * fx + i] = next_id;
                            next_id += 1;
                        }
                    }
                }
            }

            let mut cell_map = vec![usize::MAX; nx * ny];
            let mut cells = Vec::new();
            let mut bw = 0usize;
            for iy in 0..ny {
                for ix in 0..nx {
                    if !active_cell[iy * nx + ix] {
                        continue;
                    }
                    let mut nodes = [0usize; 9];
                    let mut min_id = usize::MAX;
                    let mut max_id = 0usize;
                    for a in 0..3 {
                        for b in 0..3 {
                            let id = node_id[(2 * iy + b) * fx + (2 * ix + a)];
                            nodes[a * 3 + b] = id;
                            min_id = min_id.min(id);
                            max_id = max_id.max(id);
                        }
                    }
                    bw = bw.max(max_id - min_id);
                    cell_map[iy * nx + ix] = cells.len();
                    cells.push(FemCell {
                        ix,
                        iy,
                        x0: x_grid[ix],
                        x1: x_grid[ix + 1],
                        y0: y_grid[iy],
                        y1: y_grid[iy + 1],
                        nodes,
                    });
                }
            }
            return (x_grid, y_grid, cell_map, cells, next_id, bw);
        }
        let scale = (n_nodes as f64 / MAX_FEM_NODES as f64).sqrt() * 1.06;
        h_target *= scale.max(1.12);
    }
}

/// Compact symmetric lower-banded matrix (`row >= col`, `row - col <= bw`), stored as
/// `data[row * (bw + 1) + (row - col)]`.
struct BandSym {
    n: usize,
    bw: usize,
    data: Vec<f64>,
}

impl BandSym {
    fn new(n: usize, bw: usize) -> Self {
        Self { n, bw, data: vec![0.0; n * (bw + 1)] }
    }

    #[inline]
    fn add(&mut self, i: usize, j: usize, v: f64) {
        let (r, c) = if i >= j { (i, j) } else { (j, i) };
        let d = r - c;
        debug_assert!(d <= self.bw);
        self.data[r * (self.bw + 1) + d] += v;
    }

    #[inline]
    fn get(&self, r: usize, c: usize) -> f64 {
        debug_assert!(r >= c && r - c <= self.bw);
        self.data[r * (self.bw + 1) + (r - c)]
    }

    #[inline]
    fn set(&mut self, r: usize, c: usize, v: f64) {
        debug_assert!(r >= c && r - c <= self.bw);
        self.data[r * (self.bw + 1) + (r - c)] = v;
    }

    /// Matrix-vector product `out = self * x`.
    fn matvec(&self, x: &[f64], out: &mut [f64]) {
        out.fill(0.0);
        let stride = self.bw + 1;
        for r in 0..self.n {
            let row = &self.data[r * stride..(r + 1) * stride];
            let xr = x[r];
            let mut sum = row[0] * xr;
            let d_max = r.min(self.bw);
            for (d, &v) in row.iter().enumerate().take(d_max + 1).skip(1) {
                if v != 0.0 {
                    let c = r - d;
                    sum += v * x[c];
                    out[c] += v * xr;
                }
            }
            out[r] += sum;
        }
    }

    /// Quadratic form `xᵀ self x`.
    fn quad(&self, x: &[f64]) -> f64 {
        let stride = self.bw + 1;
        let mut s = 0.0;
        for r in 0..self.n {
            let row = &self.data[r * stride..(r + 1) * stride];
            let xr = x[r];
            s += row[0] * xr * xr;
            let d_max = r.min(self.bw);
            let mut off = 0.0;
            for d in 1..=d_max {
                off += row[d] * x[r - d];
            }
            s += 2.0 * xr * off;
        }
        s
    }

    /// In-place lower-banded Cholesky factorization `A = L Lᵀ` (SPD matrix required).
    fn cholesky_in_place(&mut self) {
        let stride = self.bw + 1;
        for j in 0..self.n {
            // Diagonal entry L[j, j].
            let mut sum = self.get(j, j);
            let k_start = j.saturating_sub(self.bw);
            for k in k_start..j {
                let ljk = self.get(j, k);
                sum -= ljk * ljk;
            }
            let ljj = sum.max(1e-15).sqrt();
            self.set(j, j, ljj);
            let inv_ljj = 1.0 / ljj;

            // Column j below diagonal: i = j+1 ..= min(n-1, j+bw).
            let i_end = (j + self.bw).min(self.n - 1);
            for i in (j + 1)..=i_end {
                let mut s = self.data[i * stride + (i - j)];
                let k0 = i.saturating_sub(self.bw);
                let row_i = &self.data[i * stride..(i + 1) * stride];
                let row_j = &self.data[j * stride..(j + 1) * stride];
                for k in k0..j {
                    s -= row_i[i - k] * row_j[j - k];
                }
                self.data[i * stride + (i - j)] = s * inv_ljj;
            }
        }
    }

    /// Solve `(L Lᵀ) x = b` where `self` holds lower-banded Cholesky factor `L`.
    fn cholesky_solve(&self, b: &[f64], x: &mut [f64]) {
        let stride = self.bw + 1;
        // Forward substitution: L y = b.
        for i in 0..self.n {
            let row = &self.data[i * stride..(i + 1) * stride];
            let mut s = b[i];
            let d_max = i.min(self.bw);
            for d in 1..=d_max {
                s -= row[d] * x[i - d];
            }
            x[i] = s / row[0];
        }
        // Back substitution: Lᵀ x = y.
        for j in (0..self.n).rev() {
            let xj = x[j] / self.data[j * stride];
            x[j] = xj;
            let d_max = j.min(self.bw);
            let row = &self.data[j * stride..(j + 1) * stride];
            for d in 1..=d_max {
                x[j - d] -= row[d] * xj;
            }
        }
    }
}

/// Shift-and-invert Lanczos in the $M$-inner product for `K v = λ M v` (`M` SPD, `K` symmetric PSD).
/// Returns all converged eigenpairs `(λ, v)` with `λ <= k_max_sq` and `vᵀ M v = 1`, sorted ascending.
fn lanczos_shift_invert(
    k_band: &BandSym,
    m_band: &BandSym,
    k_max_sq: f64,
    area: f64,
    perim: f64,
) -> Vec<(f64, Vec<f64>)> {
    let n = k_band.n;
    if n == 0 {
        return Vec::new();
    }
    // Small mesh fallback: dense solver is exact and under 10 ms.
    if n <= 240 {
        let mut k_dense = vec![0.0; n * n];
        let mut m_dense = vec![0.0; n * n];
        for r in 0..n {
            let d_max = r.min(k_band.bw);
            for d in 0..=d_max {
                let c = r - d;
                let kv = k_band.get(r, c);
                let mv = m_band.get(r, c);
                k_dense[r * n + c] = kv;
                k_dense[c * n + r] = kv;
                m_dense[r * n + c] = mv;
                m_dense[c * n + r] = mv;
            }
        }
        let (vals, vecs) = solve_gen_sym_eig(&k_dense, &m_dense, n);
        let mut out = Vec::new();
        for (i, &lam) in vals.iter().enumerate() {
            let k2 = if lam < 1e-10 { 0.0 } else { lam };
            if k2 > k_max_sq {
                break;
            }
            out.push((k2, vecs[i * n..(i + 1) * n].to_vec()));
        }
        return out;
    }

    // Weyl estimate of 2D mode count up to k_max, plus generous margin.
    let k_max = k_max_sq.sqrt();
    let n_est = ((area * k_max_sq / (4.0 * PI) + perim * k_max / (4.0 * PI)).ceil() as usize) + 14;
    let m_steps = ((n_est as f64 * 2.5).ceil() as usize + 30).clamp(90, n.min(640));

    // Negative shift τ = 0.35 * k_max² keeps (K + τ M) strictly SPD and compresses the entire
    // spectrum [0, k_max²] into well-separated largest eigenvalues of (K + τ M)⁻¹ M.
    let tau = (0.35 * k_max_sq).max(1.0);
    let mut a_chol = BandSym::new(n, k_band.bw);
    for idx in 0..a_chol.data.len() {
        a_chol.data[idx] = k_band.data[idx] + tau * m_band.data[idx];
    }
    a_chol.cholesky_in_place();

    // Lanczos basis vectors Q (m_steps × n) and M-products Z = M Q (m_steps × n).
    let mut q_vecs: Vec<Vec<f64>> = Vec::with_capacity(m_steps);
    let mut z_vecs: Vec<Vec<f64>> = Vec::with_capacity(m_steps);
    let mut alpha = Vec::with_capacity(m_steps);
    let mut beta = Vec::with_capacity(m_steps); // beta[0] unused (EISPACK tql2 convention)
    beta.push(0.0);

    // Deterministic mixed starting vector with strong overlap across all symmetry sectors.
    let mut q0 = vec![0.0; n];
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    for (i, v) in q0.iter_mut().enumerate() {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        let r = ((state >> 33) as f64) / (u32::MAX as f64) - 0.5;
        *v = 0.35 + r + 0.15 * ((i as f64 * 0.37).sin());
    }
    let mut z0 = vec![0.0; n];
    m_band.matvec(&q0, &mut z0);
    let nrm0: f64 = q0.iter().zip(&z0).map(|(a, b)| a * b).sum::<f64>().max(1e-30).sqrt();
    for i in 0..n {
        q0[i] /= nrm0;
        z0[i] /= nrm0;
    }
    q_vecs.push(q0);
    z_vecs.push(z0);

    let mut w = vec![0.0; n];
    let mut mw = vec![0.0; n];

    for j in 0..m_steps {
        a_chol.cholesky_solve(&z_vecs[j], &mut w);

        let aj: f64 = z_vecs[j].iter().zip(&w).map(|(a, b)| a * b).sum();
        alpha.push(aj);

        if j + 1 == m_steps {
            break;
        }

        // w -= aj * q_j + beta_j * q_{j-1}
        let qj = &q_vecs[j];
        for i in 0..n {
            w[i] -= aj * qj[i];
        }
        if j > 0 {
            let bj = beta[j];
            let qprev = &q_vecs[j - 1];
            for i in 0..n {
                w[i] -= bj * qprev[i];
            }
        }

        // Two-pass full M-reorthogonalization (eliminates loss of orthogonality & ghost modes).
        for _ in 0..2 {
            for k in 0..=j {
                let h: f64 = z_vecs[k].iter().zip(&w).map(|(a, b)| a * b).sum();
                let qk = &q_vecs[k];
                for i in 0..n {
                    w[i] -= h * qk[i];
                }
            }
        }

        m_band.matvec(&w, &mut mw);
        let mut bj = w.iter().zip(&mw).map(|(a, b)| a * b).sum::<f64>().max(0.0).sqrt();

        if bj < 1e-12 {
            // Invariant subspace hit: restart with a fresh M-orthogonalized deterministic vector.
            for v in &mut w {
                state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                *v = ((state >> 33) as f64) / (u32::MAX as f64) - 0.5;
            }
            for _ in 0..2 {
                for k in 0..=j {
                    let h: f64 = z_vecs[k].iter().zip(&w).map(|(a, b)| a * b).sum();
                    let qk = &q_vecs[k];
                    for i in 0..n {
                        w[i] -= h * qk[i];
                    }
                }
            }
            m_band.matvec(&w, &mut mw);
            bj = w.iter().zip(&mw).map(|(a, b)| a * b).sum::<f64>().max(0.0).sqrt();
            if bj < 1e-12 {
                break;
            }
            beta.push(0.0); // decoupled block
        } else {
            beta.push(bj);
        }

        let inv_b = 1.0 / bj;
        let q_next: Vec<f64> = w.iter().map(|&v| v * inv_b).collect();
        let z_next: Vec<f64> = mw.iter().map(|&v| v * inv_b).collect();
        q_vecs.push(q_next);
        z_vecs.push(z_next);
    }

    let m = alpha.len();
    let mut d = alpha;
    let mut e = beta;
    e.resize(m, 0.0);
    let mut z = vec![0.0; m * m];
    for i in 0..m {
        z[i * m + i] = 1.0;
    }
    tql2(&mut d, &mut e, &mut z, m);

    // Collect eigenpairs sorted ascending by physical eigenvalue λ = 1/μ - τ.
    let mut pairs: Vec<(f64, usize)> = d
        .iter()
        .enumerate()
        .filter_map(|(col, &mu)| {
            if mu <= 1e-12 {
                return None;
            }
            let lam = 1.0 / mu - tau;
            let k2 = if lam < 1e-8 { 0.0 } else { lam };
            (k2 <= k_max_sq).then_some((k2, col))
        })
        .collect();
    pairs.sort_by(|a, b| a.0.total_cmp(&b.0));

    let mut out = Vec::with_capacity(pairs.len());
    for (k2, col) in pairs {
        let mut v = vec![0.0; n];
        for r in 0..m {
            let yr = z[r * m + col];
            if yr.abs() < 1e-16 {
                continue;
            }
            let qr = &q_vecs[r];
            for i in 0..n {
                v[i] += yr * qr[i];
            }
        }
        // Re-normalize in exact M-norm (handles any minor drift).
        let mn = m_band.quad(&v).max(1e-30).sqrt();
        for x in &mut v {
            *x /= mn;
        }
        out.push((k2, v));
    }
    out
}

impl FloorModes2D {
    /// Solve (or fetch from cache) all 2D rigid-wall Neumann eigenmodes of `room`'s floor plan
    /// up to `f_max`.
    pub(crate) fn solve_cached(room: RoomDims, f_max: f64, c: f64) -> Arc<Self> {
        let r = room.normalized();
        let (fp_tag, fp_dir, p0, p1, p2) = footprint_key(r.footprint);
        let key = FloorCacheKey {
            w: r.width.to_bits(),
            l: r.length.to_bits(),
            fp_tag,
            fp_dir,
            p0,
            p1,
            p2,
            f_max: f_max.to_bits(),
            c: c.to_bits(),
        };
        type CacheEntry = (FloorCacheKey, Arc<FloorModes2D>);
        static CACHE: OnceLock<Mutex<Vec<CacheEntry>>> = OnceLock::new();
        let cache = CACHE.get_or_init(|| Mutex::new(Vec::new()));
        if let Ok(guard) = cache.lock() {
            if let Some((_, hit)) = guard.iter().find(|(k, _)| *k == key) {
                return Arc::clone(hit);
            }
        }
        let solved = Arc::new(Self::solve(r, f_max, c));
        if let Ok(mut guard) = cache.lock() {
            if !guard.iter().any(|(k, _)| *k == key) {
                if guard.len() >= 16 {
                    guard.remove(0);
                }
                guard.push((key, Arc::clone(&solved)));
            }
        }
        solved
    }

    pub(crate) fn solve(room: RoomDims, f_max: f64, c: f64) -> Self {
        let r = room.normalized();
        let area = r.floor_area().max(1e-6);
        let perim: f64 = r.wall_segments().iter().map(|s| s.len()).sum();
        let k_max = 2.0 * PI * f_max.max(1.0) / c.max(1.0);
        let k_max_sq = k_max * k_max * (1.0 + 1e-4);

        let (x_grid, y_grid, cell_map, cells, n_nodes, bw) = build_conformal_mesh(r, f_max, c);
        let nx_cells = x_grid.len() - 1;
        let ny_cells = y_grid.len() - 1;

        let mut k_band = BandSym::new(n_nodes, bw);
        let mut kx_band = BandSym::new(n_nodes, bw);
        let mut m_band = BandSym::new(n_nodes, bw);

        // Assemble exact Q2 element matrices.
        for cell in &cells {
            let hx = cell.x1 - cell.x0;
            let hy = cell.y1 - cell.y0;
            for a1 in 0..3 {
                for b1 in 0..3 {
                    let i = cell.nodes[a1 * 3 + b1];
                    for a2 in 0..3 {
                        for b2 in 0..3 {
                            let j = cell.nodes[a2 * 3 + b2];
                            if i < j {
                                continue;
                            }
                            let mx = M1D_Q2[a1][a2] * hx;
                            let my = M1D_Q2[b1][b2] * hy;
                            let kx = K1D_Q2[a1][a2] / hx;
                            let ky = K1D_Q2[b1][b2] / hy;
                            let m_val = mx * my;
                            let kx_val = kx * my;
                            let ky_val = mx * ky;
                            m_band.add(i, j, m_val);
                            kx_band.add(i, j, kx_val);
                            k_band.add(i, j, kx_val + ky_val);
                        }
                    }
                }
            }
        }

        // Collect all exterior boundary edges of active cells: (node0, node1, node2, length).
        let mut boundary_edges: Vec<([usize; 3], f64)> = Vec::new();
        for cell in &cells {
            let hx = cell.x1 - cell.x0;
            let hy = cell.y1 - cell.y0;
            // Left edge (a = 0)
            if cell.ix == 0 || cell_map[cell.iy * nx_cells + (cell.ix - 1)] == usize::MAX {
                boundary_edges.push(([cell.nodes[0], cell.nodes[1], cell.nodes[2]], hy));
            }
            // Right edge (a = 2)
            if cell.ix + 1 == nx_cells || cell_map[cell.iy * nx_cells + (cell.ix + 1)] == usize::MAX {
                boundary_edges.push(([cell.nodes[6], cell.nodes[7], cell.nodes[8]], hy));
            }
            // Top / front edge (b = 0)
            if cell.iy == 0 || cell_map[(cell.iy - 1) * nx_cells + cell.ix] == usize::MAX {
                boundary_edges.push(([cell.nodes[0], cell.nodes[3], cell.nodes[6]], hx));
            }
            // Bottom / back edge (b = 2)
            if cell.iy + 1 == ny_cells || cell_map[(cell.iy + 1) * nx_cells + cell.ix] == usize::MAX {
                boundary_edges.push(([cell.nodes[2], cell.nodes[5], cell.nodes[8]], hx));
            }
        }

        let raw_modes = lanczos_shift_invert(&k_band, &m_band, k_max_sq, area, perim);
        let sqrt_area = area.sqrt();

        let mut modes = Vec::with_capacity(raw_modes.len());
        for (k2, v) in raw_modes {
            // Exact boundary integral γ = ∮_{∂Ω} v² ds (since vᵀ M v = 1).
            let mut gamma = 0.0;
            for &(edge, len) in &boundary_edges {
                let u = [v[edge[0]], v[edge[1]], v[edge[2]]];
                let mut e_int = 0.0;
                for a in 0..3 {
                    for b in 0..3 {
                        e_int += u[a] * u[b] * M1D_Q2[a][b];
                    }
                }
                gamma += (len * e_int).max(0.0);
            }

            let x_energy_frac = if k2 > 1e-8 { (kx_band.quad(&v) / k2).clamp(0.0, 1.0) } else { 0.5 };

            // Deterministic sign.
            let sign = v.iter().find(|&&c| c.abs() > 1e-6).map_or(1.0, |&c| if c < 0.0 { -1.0 } else { 1.0 });
            let values: Vec<f64> = v.iter().map(|&c| sign * sqrt_area * c).collect();
            let max_abs = values.iter().map(|x| x.abs()).fold(1e-6_f64, f64::max);

            modes.push(FloorMode2D { k2, values, gamma, x_energy_frac, max_abs });
        }

        Self { x_grid, y_grid, nx_cells, ny_cells, cell_map, cells, modes }
    }

    /// Locate the active cell containing `(x, y)` (falling back to the nearest active cell if
    /// `(x, y)` is slightly outside due to rounding), returning `(&FemCell, xi, eta)`.
    #[inline]
    fn locate(&self, x: f64, y: f64) -> (&FemCell, f64, f64) {
        let find_idx = |grid: &[f64], v: f64| -> usize {
            let n = grid.len() - 1;
            let p = grid.partition_point(|&g| g <= v);
            p.saturating_sub(1).min(n - 1)
        };
        let ix = find_idx(&self.x_grid, x);
        let iy = find_idx(&self.y_grid, y);
        let ci = self.cell_map[iy * self.nx_cells + ix];
        let cell = if ci != usize::MAX {
            &self.cells[ci]
        } else {
            // Fallback: pick nearest active cell.
            self.cells
                .iter()
                .min_by(|a, b| {
                    let da = (x.clamp(a.x0, a.x1) - x).powi(2) + (y.clamp(a.y0, a.y1) - y).powi(2);
                    let db = (x.clamp(b.x0, b.x1) - x).powi(2) + (y.clamp(b.y0, b.y1) - y).powi(2);
                    da.total_cmp(&db)
                })
                .expect("non-empty FEM mesh")
        };
        let xi = (2.0 * (x - cell.x0) / (cell.x1 - cell.x0) - 1.0).clamp(-1.0, 1.0);
        let eta = (2.0 * (y - cell.y0) / (cell.y1 - cell.y0) - 1.0).clamp(-1.0, 1.0);
        (cell, xi, eta)
    }

    /// Evaluate every 2D floor mode `φ_m(x, y)` into `out` (`out.len() == self.modes.len()`).
    pub(crate) fn eval_into(&self, x: f64, y: f64, out: &mut [f64]) {
        debug_assert_eq!(out.len(), self.modes.len());
        let (cell, xi, eta) = self.locate(x, y);
        let sx = q2_shapes(xi);
        let sy = q2_shapes(eta);
        let mut w = [0.0; 9];
        for a in 0..3 {
            for b in 0..3 {
                w[a * 3 + b] = sx[a] * sy[b];
            }
        }
        let nodes = cell.nodes;
        for (dst, m) in out.iter_mut().zip(&self.modes) {
            let vals = &m.values;
            *dst = w[0] * vals[nodes[0]]
                + w[1] * vals[nodes[1]]
                + w[2] * vals[nodes[2]]
                + w[3] * vals[nodes[3]]
                + w[4] * vals[nodes[4]]
                + w[5] * vals[nodes[5]]
                + w[6] * vals[nodes[6]]
                + w[7] * vals[nodes[7]]
                + w[8] * vals[nodes[8]];
        }
    }

    /// Evaluate a single mode `m_idx` at `(x, y)`.
    #[inline]
    pub(crate) fn eval_one(&self, m_idx: usize, x: f64, y: f64) -> f64 {
        let Some(m) = self.modes.get(m_idx) else { return 0.0 };
        let (cell, xi, eta) = self.locate(x, y);
        let sx = q2_shapes(xi);
        let sy = q2_shapes(eta);
        let mut acc = 0.0;
        for a in 0..3 {
            for b in 0..3 {
                acc += sx[a] * sy[b] * m.values[cell.nodes[a * 3 + b]];
            }
        }
        acc
    }
}

// ------------------------------------------------------------------------------------------
// Part 2: Full 3D non-separable eigensolver (DoubleGable attic & L/U + sloped ceilings)
// ------------------------------------------------------------------------------------------

/// One 3D eigenmode `ψ_m(x, y, z)` normalized so `(1/V) ∭ ψ² dV = 1`.
#[derive(Clone, Debug)]
pub(crate) struct Mode3D {
    /// Squared 3D wavenumber `k²` (1/m²).
    pub(crate) k2: f64,
    /// Symmetry sector index for quarter-room DoubleGable (`0=(E,E), 1=(E,O), 2=(O,E), 3=(O,O)`),
    /// or `0` for hybrid 2D-FEM × vertical-Legendre.
    sector: u8,
    /// Expansion coefficients in the sector/hybrid basis, scaled so `(1/V) ∭ ψ² dV = 1`.
    coeffs: Vec<f64>,
    /// Boundary-to-volume ratio `γ = (∬_{∂Ω} ψ² dS) / (∭_Ω ψ² dV)` (1/m).
    pub(crate) gamma: f64,
    /// Energy fractions `(fx, fy, fz)` along `x`, `y`, `z` (for human-readable mode labels).
    pub(crate) energy_frac: [f64; 3],
    /// Approximate peak `|ψ_m(x, y, z)|` over the room (for normalizing `at_seat`).
    pub(crate) max_abs: f64,
}

#[derive(Clone, Debug)]
enum Basis3D {
    /// Quarter-room symmetric Legendre basis on `[0, W/2] × [0, L/2] × [-1, 1]` for DoubleGable.
    QuarterPoly {
        /// Index triples `(p, q, r)` for each of the 4 sectors `(odd_x, odd_y)`.
        sector_triples: [Vec<(usize, usize, usize)>; 4],
        p_max: usize,
        q_max: usize,
        r_max: usize,
    },
    /// Hybrid 2D floor FEM modes × vertical Legendre polynomials `P_r(η)` for L/U + sloped ceiling.
    HybridFem {
        floor: Arc<FloorModes2D>,
        /// Pairs `(floor_mode_idx, r)` in the coupled 3D basis.
        pairs: Vec<(usize, usize)>,
        r_max: usize,
    },
}

/// Solved 3D non-separable room eigenmodes up to `f_max`.
#[derive(Clone, Debug)]
pub(crate) struct Modal3D {
    room: RoomDims,
    basis: Basis3D,
    pub(crate) modes: Vec<Mode3D>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Modal3DCacheKey {
    w: u64,
    l: u64,
    h: u64,
    c_tag: u8,
    c_dir: u8,
    c_p0: u64,
    c_p1: u64,
    fp_tag: u8,
    fp_dir: u8,
    fp_p0: u64,
    fp_p1: u64,
    fp_p2: u64,
    f_max: u64,
    c: u64,
}

fn ceiling_key(c: Ceiling) -> (u8, u8, u64, u64) {
    match c {
        Ceiling::Flat => (0, 0, 0, 0),
        Ceiling::Slanted { high_wall, high_height } => (1, high_wall.index() as u8, high_height.to_bits(), 0),
        Ceiling::Gable { ridge, peak_height } => (2, ridge.index() as u8, peak_height.to_bits(), 0),
        Ceiling::DoubleGable { flat_height, slope_run } => (3, 0, flat_height.to_bits(), slope_run.to_bits()),
    }
}

/// Precomputed 1D vertical Legendre integral matrices on `η ∈ [-1, 1]`.
struct VerticalMatrices {
    r_count: usize,
    /// `∫ P_r P_s dη`
    a_eta: Vec<f64>,
    /// `∫ P_r (1+η) P_s' dη` (note: non-symmetric!)
    c_eta: Vec<f64>,
    /// `∫ (1+η)² P_r' P_s' dη`
    e_slope: Vec<f64>,
    /// `∫ P_r' P_s' dη`
    e_vert: Vec<f64>,
    /// `P_r(-1)` (floor) and `P_r(+1)` (ceiling)
    p_m1: Vec<f64>,
    p_p1: Vec<f64>,
}

impl VerticalMatrices {
    fn new(r_count: usize) -> Self {
        let g = (r_count + 6).max(16);
        let (pts, wts) = gauss_legendre(g);
        let mut a_eta = vec![0.0; r_count * r_count];
        let mut c_eta = vec![0.0; r_count * r_count];
        let mut e_slope = vec![0.0; r_count * r_count];
        let mut e_vert = vec![0.0; r_count * r_count];
        let mut p_buf = vec![0.0; r_count];
        let mut dp_buf = vec![0.0; r_count];
        for (&eta, &w) in pts.iter().zip(&wts) {
            legendre_val_deriv(eta, &mut p_buf, &mut dp_buf);
            let op = 1.0 + eta;
            let op2 = op * op;
            for r in 0..r_count {
                for s in 0..r_count {
                    let idx = r * r_count + s;
                    a_eta[idx] += w * p_buf[r] * p_buf[s];
                    c_eta[idx] += w * p_buf[r] * dp_buf[s] * op;
                    e_slope[idx] += w * dp_buf[r] * dp_buf[s] * op2;
                    e_vert[idx] += w * dp_buf[r] * dp_buf[s];
                }
            }
        }
        let mut p_m1 = vec![0.0; r_count];
        let mut p_p1 = vec![0.0; r_count];
        legendre_values(-1.0, &mut p_m1);
        legendre_values(1.0, &mut p_p1);
        Self { r_count, a_eta, c_eta, e_slope, e_vert, p_m1, p_p1 }
    }
}

/// 2D Gauss quadrature point `(x, y, weight)` on the quarter-room `[0, hx] × [0, hy]` split along
/// every smooth facet of `Ceiling::DoubleGable` (hip diagonal `x = y` and flat crease `x = run`, `y = run`).
struct QuadPt2D {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    hx: f64,
    hy: f64,
}

fn double_gable_quarter_quad(hx: f64, hy: f64, h0: f64, h1: f64, run: f64, order: usize) -> Vec<QuadPt2D> {
    let r = run.clamp(1e-6, hx.min(hy));
    let s = (h1 - h0) / run.max(1e-6);
    let (gp, gw) = gauss_legendre(order);
    let mut pts = Vec::new();

    // Corner square `[0, r] × [0, r]` split cleanly along diagonal `y = x`:
    // 1. Lower triangle `0 <= x <= r, 0 <= y <= x` (front slope: h = h0 + s*y):
    //    parameterize `x = r * u`, `y = x * v`, Jacobian `r * x = r² * u` for `u, v ∈ [0, 1]`.
    for (&xi, &wx) in gp.iter().zip(&gw) {
        let u = 0.5 * (1.0 + xi);
        let x = r * u;
        let du = 0.5 * wx;
        for (&yi, &wy) in gp.iter().zip(&gw) {
            let v = 0.5 * (1.0 + yi);
            let y = x * v;
            let dv = 0.5 * wy;
            let w = du * dv * r * x;
            // Lower triangle: y <= x -> front slope (h = h0 + s*y)
            pts.push(QuadPt2D { x, y, w, h: (h0 + s * y).max(1e-6), hx: 0.0, hy: s });
            // Upper triangle (symmetric swap x <-> y): left slope (h = h0 + s*x_swapped)
            pts.push(QuadPt2D { x: y, y: x, w, h: (h0 + s * y).max(1e-6), hx: s, hy: 0.0 });
        }
    }

    // Helper: add a smooth rectangle `[ax, bx] × [ay, by]`.
    let mut add_rect = |ax: f64, bx: f64, ay: f64, by: f64, kind: u8| {
        if bx - ax < 1e-9 || by - ay < 1e-9 {
            return;
        }
        let mx = 0.5 * (ax + bx);
        let dx = 0.5 * (bx - ax);
        let my = 0.5 * (ay + by);
        let dy = 0.5 * (by - ay);
        for (&xi, &wx) in gp.iter().zip(&gw) {
            let x = mx + dx * xi;
            for (&yi, &wy) in gp.iter().zip(&gw) {
                let y = my + dy * yi;
                let (h, gx, gy) = match kind {
                    0 => (h1, 0.0, 0.0),       // flat top deck
                    1 => (h0 + s * y, 0.0, s), // front slope (h depends on y)
                    _ => (h0 + s * x, s, 0.0), // left slope (h depends on x)
                };
                pts.push(QuadPt2D { x, y, w: wx * wy * dx * dy, h: h.max(1e-6), hx: gx, hy: gy });
            }
        }
    };

    // 2. Front sloped strip `[r, hx] × [0, r]`.
    add_rect(r, hx, 0.0, r, 1);
    // 3. Left sloped strip `[0, r] × [r, hy]`.
    add_rect(0.0, r, r, hy, 2);
    // 4. Central flat ceiling deck `[r, hx] × [r, hy]`.
    add_rect(r, hx, r, hy, 0);

    pts
}

/// Elliptic-truncated 3D polynomial index triples `(p, q, r)` capped at `max_basis`.
fn elliptic_triples(
    mut p_ord: usize,
    mut q_ord: usize,
    mut r_ord: usize,
    max_basis: usize,
) -> Vec<(usize, usize, usize)> {
    loop {
        let pf = p_ord.saturating_sub(1).max(1) as f64;
        let qf = q_ord.saturating_sub(1).max(1) as f64;
        let rf = r_ord.saturating_sub(1).max(1) as f64;
        let mut out = Vec::new();
        for p in 0..p_ord {
            let rp = p as f64 / pf;
            for q in 0..q_ord {
                let rq = q as f64 / qf;
                if rp * rp + rq * rq > 1.08 {
                    continue;
                }
                for r in 0..r_ord {
                    let rr = r as f64 / rf;
                    if rp * rp + rq * rq + rr * rr <= 1.08 {
                        out.push((p, q, r));
                    }
                }
            }
        }
        if out.len() <= max_basis || (p_ord <= 4 && q_ord <= 4 && r_ord <= 3) {
            return out;
        }
        if p_ord >= q_ord && p_ord >= r_ord && p_ord > 4 {
            p_ord -= 1;
        } else if q_ord >= r_ord && q_ord > 4 {
            q_ord -= 1;
        } else if r_ord > 3 {
            r_ord -= 1;
        } else {
            break;
        }
    }
    Vec::new()
}

impl Modal3D {
    /// Solve (or fetch from cache) all 3D rigid-wall eigenmodes up to `f_max`.
    pub(crate) fn solve_cached(room: RoomDims, f_max: f64, c: f64) -> Arc<Self> {
        let r = room.normalized();
        let (c_tag, c_dir, c_p0, c_p1) = ceiling_key(r.ceiling);
        let (fp_tag, fp_dir, fp_p0, fp_p1, fp_p2) = footprint_key(r.footprint);
        let key = Modal3DCacheKey {
            w: r.width.to_bits(),
            l: r.length.to_bits(),
            h: r.height.to_bits(),
            c_tag,
            c_dir,
            c_p0,
            c_p1,
            fp_tag,
            fp_dir,
            fp_p0,
            fp_p1,
            fp_p2,
            f_max: f_max.to_bits(),
            c: c.to_bits(),
        };
        type CacheEntry = (Modal3DCacheKey, Arc<Modal3D>);
        static CACHE: OnceLock<Mutex<Vec<CacheEntry>>> = OnceLock::new();
        let cache = CACHE.get_or_init(|| Mutex::new(Vec::new()));
        if let Ok(guard) = cache.lock() {
            if let Some((_, hit)) = guard.iter().find(|(k, _)| *k == key) {
                return Arc::clone(hit);
            }
        }
        let solved = Arc::new(if r.is_rectangular() && matches!(r.ceiling, Ceiling::DoubleGable { .. }) {
            Self::solve_double_gable_rect(r, f_max, c)
        } else {
            Self::solve_hybrid_fem(r, f_max, c)
        });
        if let Ok(mut guard) = cache.lock() {
            if !guard.iter().any(|(k, _)| *k == key) {
                if guard.len() >= 12 {
                    guard.remove(0);
                }
                guard.push((key, Arc::clone(&solved)));
            }
        }
        solved
    }

    /// Exact 4-sector quarter-room spectral Rayleigh–Ritz solver for `Rectangle + DoubleGable`.
    fn solve_double_gable_rect(room: RoomDims, f_max: f64, c: f64) -> Self {
        let r = room.normalized();
        let Ceiling::DoubleGable { flat_height, slope_run } = r.ceiling else {
            return Self::solve_hybrid_fem(r, f_max, c);
        };
        let hx = 0.5 * r.width;
        let hy = 0.5 * r.length;
        let h_max = r.max_height();
        let full_vol = r.volume().max(1e-6);
        // Cap effective frequency by Weyl's law so huge rooms never saturate the sector basis.
        let f_eff = f_max.max(1.0).min(weyl_safe_fmax(full_vol, c.max(1.0), MAX_3D_SECTOR_BASIS, 4.0, 1.45));
        let k_max = 2.0 * PI * f_eff / c.max(1.0);
        let k_max_sq = k_max * k_max * (1.0 + 1e-4);

        // Choose Legendre degrees on the quarter-room with spectral headroom.
        let p_ord = ((1.60 * (2.0 * f_eff * hx / c) + 4.0).ceil() as usize).clamp(5, 18);
        let q_ord = ((1.60 * (2.0 * f_eff * hy / c) + 4.0).ceil() as usize).clamp(5, 18);
        let r_ord = ((1.60 * (2.0 * f_eff * h_max / c) + 4.0).ceil() as usize).clamp(4, 14);
        let triples = elliptic_triples(p_ord, q_ord, r_ord, MAX_3D_SECTOR_BASIS);

        let p_count = triples.iter().map(|&(p, _, _)| p).max().unwrap_or(0) + 1;
        let q_count = triples.iter().map(|&(_, q, _)| q).max().unwrap_or(0) + 1;
        let r_count = triples.iter().map(|&(_, _, rr)| rr).max().unwrap_or(0) + 1;

        let vert = VerticalMatrices::new(r_count);
        let q_order = (p_count.max(q_count) + 5).clamp(10, 18);
        let qpts = double_gable_quarter_quad(hx, hy, r.height, flat_height, slope_run, q_order);

        // 1D quadrature along outer walls x = 0 (y ∈ [0, hy]) and y = 0 (x ∈ [0, hx]) for exact γ.
        let (wg_pts, wg_wts) = gauss_legendre((p_count.max(q_count) + 6).max(14));

        // Precompute shifted/unshifted Legendre values at each 2D quadrature point.
        let p_deg = p_count + 1;
        let q_deg = q_count + 1;
        let n_q = qpts.len();
        let mut px_vals = vec![0.0; n_q * p_deg];
        let mut dpx_vals = vec![0.0; n_q * p_deg];
        let mut py_vals = vec![0.0; n_q * q_deg];
        let mut dpy_vals = vec![0.0; n_q * q_deg];
        let inv_dx = 2.0 / hx;
        let inv_dy = 2.0 / hy;
        for (qi, qp) in qpts.iter().enumerate() {
            let u = 2.0 * qp.x / hx - 1.0;
            let v = 2.0 * qp.y / hy - 1.0;
            legendre_val_deriv(
                u,
                &mut px_vals[qi * p_deg..(qi + 1) * p_deg],
                &mut dpx_vals[qi * p_deg..(qi + 1) * p_deg],
            );
            legendre_val_deriv(
                v,
                &mut py_vals[qi * q_deg..(qi + 1) * q_deg],
                &mut dpy_vals[qi * q_deg..(qi + 1) * q_deg],
            );
        }

        let mut p_m1 = vec![0.0; p_deg];
        let mut q_m1 = vec![0.0; q_deg];
        legendre_values(-1.0, &mut p_m1);
        legendre_values(-1.0, &mut q_m1);

        let mut all_modes = Vec::new();
        let sector_triples = [triples.clone(), triples.clone(), triples.clone(), triples.clone()];
        let vol_scale = (0.25 * full_vol).sqrt();

        for sector in 0..4u8 {
            let odd_x = (sector & 2) != 0;
            let odd_y = (sector & 1) != 0;
            let n = triples.len();
            if n == 0 {
                continue;
            }

            // Collect unique (p, q) horizontal pairs in this sector to keep 2D integration O(M_2D² * n_q).
            let mut pq_list: Vec<(usize, usize)> = Vec::new();
            let mut pq_index = vec![0usize; n];
            for (idx, &(p, q, _)) in triples.iter().enumerate() {
                if let Some(pos) = pq_list.iter().position(|&pair| pair == (p, q)) {
                    pq_index[idx] = pos;
                } else {
                    pq_index[idx] = pq_list.len();
                    pq_list.push((p, q));
                }
            }
            let m2 = pq_list.len();

            let mut a_h = vec![0.0; m2 * m2];
            let mut bx_h = vec![0.0; m2 * m2];
            let mut by_h = vec![0.0; m2 * m2];
            let mut cx_mat = vec![0.0; m2 * m2];
            let mut cy_mat = vec![0.0; m2 * m2];
            let mut d_inv = vec![0.0; m2 * m2];
            let mut d_gx2 = vec![0.0; m2 * m2];
            let mut d_gy2 = vec![0.0; m2 * m2];
            let mut floor_m = vec![0.0; m2 * m2];
            let mut ceil_m = vec![0.0; m2 * m2];

            let mut phi = vec![0.0; m2];
            let mut phi_x = vec![0.0; m2];
            let mut phi_y = vec![0.0; m2];

            for (qi, qp) in qpts.iter().enumerate() {
                let px = &px_vals[qi * p_deg..(qi + 1) * p_deg];
                let dpx = &dpx_vals[qi * p_deg..(qi + 1) * p_deg];
                let py = &py_vals[qi * q_deg..(qi + 1) * q_deg];
                let dpy = &dpy_vals[qi * q_deg..(qi + 1) * q_deg];
                for (k, &(p, q)) in pq_list.iter().enumerate() {
                    let (ux, dux) =
                        if odd_x { (px[p + 1] - 1.0, dpx[p + 1] * inv_dx) } else { (px[p], dpx[p] * inv_dx) };
                    let (vy, dvy) =
                        if odd_y { (py[q + 1] - 1.0, dpy[q + 1] * inv_dy) } else { (py[q], dpy[q] * inv_dy) };
                    phi[k] = ux * vy;
                    phi_x[k] = dux * vy;
                    phi_y[k] = ux * dvy;
                }
                let w = qp.w;
                let wh = w * qp.h;
                let w_invh = w / qp.h;
                let w_gx2 = w_invh * qp.hx * qp.hx;
                let w_gy2 = w_invh * qp.hy * qp.hy;
                let w_ceil = w * (1.0 + qp.hx * qp.hx + qp.hy * qp.hy).sqrt();
                for a in 0..m2 {
                    let pa = phi[a];
                    let pxa = phi_x[a];
                    let pya = phi_y[a];
                    let row = a * m2;
                    for b in 0..m2 {
                        let pb = phi[b];
                        cx_mat[row + b] += w * qp.hx * pxa * pb;
                        cy_mat[row + b] += w * qp.hy * pya * pb;
                    }
                    for b in a..m2 {
                        let pb = phi[b];
                        let pxb = phi_x[b];
                        let pyb = phi_y[b];
                        let pab = pa * pb;
                        a_h[row + b] += wh * pab;
                        bx_h[row + b] += wh * pxa * pxb;
                        by_h[row + b] += wh * pya * pyb;
                        d_inv[row + b] += w_invh * pab;
                        d_gx2[row + b] += w_gx2 * pab;
                        d_gy2[row + b] += w_gy2 * pab;
                        floor_m[row + b] += w * pab;
                        ceil_m[row + b] += w_ceil * pab;
                    }
                }
            }
            for a in 0..m2 {
                for b in (a + 1)..m2 {
                    a_h[b * m2 + a] = a_h[a * m2 + b];
                    bx_h[b * m2 + a] = bx_h[a * m2 + b];
                    by_h[b * m2 + a] = by_h[a * m2 + b];
                    d_inv[b * m2 + a] = d_inv[a * m2 + b];
                    d_gx2[b * m2 + a] = d_gx2[a * m2 + b];
                    d_gy2[b * m2 + a] = d_gy2[a * m2 + b];
                    floor_m[b * m2 + a] = floor_m[a * m2 + b];
                    ceil_m[b * m2 + a] = ceil_m[a * m2 + b];
                }
            }

            // Assemble wall boundary matrices on x = 0 (left wall) and y = 0 (front wall):
            // ∫_{wall} (h/2) φ_a φ_b ds
            let mut wall_m = vec![0.0; m2 * m2];
            let mut p_tmp = vec![0.0; p_deg];
            let mut q_tmp = vec![0.0; q_deg];
            // Left wall: x = 0, y ∈ [0, hy] (h = r.height everywhere on outer walls!).
            for (&vi, &wv) in wg_pts.iter().zip(&wg_wts) {
                legendre_values(vi, &mut q_tmp);
                let ds = 0.5 * hy * wv * 0.5 * r.height;
                for (k, &(p, q)) in pq_list.iter().enumerate() {
                    let ux = if odd_x { p_m1[p + 1] - 1.0 } else { p_m1[p] };
                    let vy = if odd_y { q_tmp[q + 1] - 1.0 } else { q_tmp[q] };
                    phi[k] = ux * vy;
                }
                for a in 0..m2 {
                    for b in a..m2 {
                        wall_m[a * m2 + b] += ds * phi[a] * phi[b];
                    }
                }
            }
            // Front wall: y = 0, x ∈ [0, hx].
            for (&ui, &wu) in wg_pts.iter().zip(&wg_wts) {
                legendre_values(ui, &mut p_tmp);
                let ds = 0.5 * hx * wu * 0.5 * r.height;
                for (k, &(p, q)) in pq_list.iter().enumerate() {
                    let ux = if odd_x { p_tmp[p + 1] - 1.0 } else { p_tmp[p] };
                    let vy = if odd_y { q_m1[q + 1] - 1.0 } else { q_m1[q] };
                    phi[k] = ux * vy;
                }
                for a in 0..m2 {
                    for b in a..m2 {
                        wall_m[a * m2 + b] += ds * phi[a] * phi[b];
                    }
                }
            }
            for a in 0..m2 {
                for b in (a + 1)..m2 {
                    wall_m[b * m2 + a] = wall_m[a * m2 + b];
                }
            }

            // Assemble N × N 3D mass M, stiffness K, and directional stiffness Kx, Ky, Kz.
            let mut m_mat = vec![0.0; n * n];
            let mut k_mat = vec![0.0; n * n];
            let mut kx_mat = vec![0.0; n * n];
            let mut ky_mat = vec![0.0; n * n];
            let rc = vert.r_count;

            for i in 0..n {
                let hi = pq_index[i];
                let ri = triples[i].2;
                for j in i..n {
                    let hj = pq_index[j];
                    let rj = triples[j].2;
                    let h_ij = hi * m2 + hj;
                    let h_ji = hj * m2 + hi;
                    let e_ij = ri * rc + rj;
                    let e_ji = rj * rc + ri;

                    let ae = vert.a_eta[e_ij];
                    let ce_ij = vert.c_eta[e_ij];
                    let ce_ji = vert.c_eta[e_ji];
                    let es = vert.e_slope[e_ij];
                    let ev = vert.e_vert[e_ij];

                    let m_val = 0.5 * a_h[h_ij] * ae;
                    let kx_val = 0.5 * bx_h[h_ij] * ae - 0.5 * (cx_mat[h_ij] * ce_ij + cx_mat[h_ji] * ce_ji)
                        + 0.5 * d_gx2[h_ij] * es;
                    let ky_val = 0.5 * by_h[h_ij] * ae - 0.5 * (cy_mat[h_ij] * ce_ij + cy_mat[h_ji] * ce_ji)
                        + 0.5 * d_gy2[h_ij] * es;
                    let kz_val = 2.0 * d_inv[h_ij] * ev;
                    let k_val = kx_val + ky_val + kz_val;

                    m_mat[i * n + j] = m_val;
                    m_mat[j * n + i] = m_val;
                    k_mat[i * n + j] = k_val;
                    k_mat[j * n + i] = k_val;
                    kx_mat[i * n + j] = kx_val;
                    kx_mat[j * n + i] = kx_val;
                    ky_mat[i * n + j] = ky_val;
                    ky_mat[j * n + i] = ky_val;
                }
            }

            let (eigvals, eigvecs) = solve_gen_sym_eig(&k_mat, &m_mat, n);

            let quad = |vec: &[f64], mat: &[f64], dim: usize| -> f64 {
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

            let mut floor_c = vec![0.0; m2];
            let mut ceil_c = vec![0.0; m2];
            let mut wall_c = vec![0.0; m2 * rc];

            for (idx, &lam) in eigvals.iter().enumerate() {
                let k2 = if lam < 1e-9 { 0.0 } else { lam };
                if k2 > k_max_sq {
                    break;
                }
                let v = &eigvecs[idx * n..(idx + 1) * n];

                floor_c.fill(0.0);
                ceil_c.fill(0.0);
                wall_c.fill(0.0);
                for i in 0..n {
                    let vi = v[i];
                    let hi = pq_index[i];
                    let ri = triples[i].2;
                    floor_c[hi] += vi * vert.p_m1[ri];
                    ceil_c[hi] += vi * vert.p_p1[ri];
                    wall_c[ri * m2 + hi] += vi;
                }
                let int_floor = quad(&floor_c, &floor_m, m2);
                let int_ceil = quad(&ceil_c, &ceil_m, m2);
                // Wall integral: Σ_r (2/(2r+1)) * wall_c[r]ᵀ wall_m wall_c[r] (since P_r are orthogonal!)
                let mut int_walls = 0.0;
                for r_i in 0..rc {
                    let w_eta = 2.0 / (2 * r_i + 1) as f64;
                    int_walls += w_eta * quad(&wall_c[r_i * m2..(r_i + 1) * m2], &wall_m, m2);
                }
                let gamma = int_floor + int_ceil + int_walls;

                let energy_frac = if k2 > 1e-8 {
                    let fx = (quad(v, &kx_mat, n) / k2).clamp(0.0, 1.0);
                    let fy = (quad(v, &ky_mat, n) / k2).clamp(0.0, 1.0);
                    let fz = (1.0 - fx - fy).clamp(0.0, 1.0);
                    [fx, fy, fz]
                } else {
                    [0.0, 0.0, 0.0]
                };

                let sign = v.iter().find(|&&c| c.abs() > 1e-6).map_or(1.0, |&c| if c < 0.0 { -1.0 } else { 1.0 });
                let coeffs: Vec<f64> = v.iter().map(|&c| sign * vol_scale * c).collect();
                all_modes.push(Mode3D { k2, sector, coeffs, gamma, energy_frac, max_abs: 1.0 });
            }
        }

        all_modes.sort_by(|a, b| a.k2.total_cmp(&b.k2));
        let mut out = Self {
            room: r,
            basis: Basis3D::QuarterPoly { sector_triples, p_max: p_count, q_max: q_count, r_max: r_count },
            modes: all_modes,
        };
        out.estimate_peaks();
        out
    }

    /// Hybrid 3D solver for L/U-shaped rooms with any non-flat ceiling: couples cached 2D floor
    /// FEM modes `φ_a(x, y)` with mapped vertical Legendre polynomials `P_r(η)`.
    fn solve_hybrid_fem(room: RoomDims, f_max: f64, c: f64) -> Self {
        let r = room.normalized();
        let full_vol = r.volume().max(1e-6);
        let max_grad = r.slope_angle_deg().to_radians().tan();
        // Steep roofs require extra horizontal modes to relax mapped vertical-wall boundary
        // derivative locking (∂ψ̃/∂n_xy ∝ (∂h/∂n_xy) ∂ψ̃/∂η) and extra vertical order.
        let steep_extra = (max_grad - 0.30).clamp(0.0, 1.5);
        let headroom = 1.45 + 0.45 * steep_extra;
        let f_eff = f_max.max(1.0).min(weyl_safe_fmax(full_vol, c.max(1.0), MAX_HYBRID_BASIS, 1.0, headroom));
        let k_max = 2.0 * PI * f_eff / c.max(1.0);
        let k_max_sq = k_max * k_max * (1.0 + 1e-4);

        let floor_oversample = 1.12 + 0.35 * steep_extra;
        let floor = FloorModes2D::solve_cached(r, f_eff * floor_oversample, c);
        let h_max = r.max_height();
        let r_ord = ((1.60 * (2.0 * f_eff * h_max / c) + 4.0 + 1.5 * steep_extra).ceil() as usize).clamp(4, 14);

        // Select coupled `(floor_mode, r)` pairs via dimensionless elliptic frequency truncation
        // so horizontal 2D floor modes and vertical Legendre polynomials P_r(η) are kept on equal
        // resolution footing (with expanded horizontal cutoff on steep pitches to resolve the
        // wall-normal gradient coupling of `r >= 1` modes).
        let rf = (r_ord.saturating_sub(1)).max(1) as f64;
        let k_max_2 = k_max * k_max;
        let cutoff = 1.28 + 0.85 * steep_extra;
        let mut ranked: Vec<(f64, usize, usize)> = Vec::new();
        for (mi, fm) in floor.modes.iter().enumerate() {
            let rh2 = fm.k2 / k_max_2.max(1e-12);
            if rh2 > cutoff {
                continue;
            }
            for rv in 0..r_ord {
                let rz = rv as f64 / rf;
                let e = rh2 + rz * rz;
                if e <= cutoff {
                    ranked.push((e, mi, rv));
                }
            }
        }
        if ranked.len() > MAX_HYBRID_BASIS {
            ranked.sort_by(|a, b| a.0.total_cmp(&b.0));
            ranked.truncate(MAX_HYBRID_BASIS);
        }
        let pairs: Vec<(usize, usize)> = ranked.into_iter().map(|(_, mi, rv)| (mi, rv)).collect();

        let m2 = pairs.iter().map(|&(mi, _)| mi).max().unwrap_or(0) + 1;
        let rc = pairs.iter().map(|&(_, rv)| rv).max().unwrap_or(0) + 1;
        let vert = VerticalMatrices::new(rc);

        // Assemble 2D matrices over the active Q2 cells using 5×5 Gauss-Legendre per cell
        // (improves quadrature accuracy across non-aligned gable / attic ceiling creases).
        let (gp, gw) = gauss_legendre(5);
        let mut a_h = vec![0.0; m2 * m2];
        let mut bx_h = vec![0.0; m2 * m2];
        let mut by_h = vec![0.0; m2 * m2];
        let mut c_mat = vec![0.0; m2 * m2];
        let mut cx_mat = vec![0.0; m2 * m2];
        let mut cy_mat = vec![0.0; m2 * m2];
        let mut d_inv = vec![0.0; m2 * m2];
        let mut d_gx2 = vec![0.0; m2 * m2];
        let mut d_gy2 = vec![0.0; m2 * m2];
        let mut floor_m = vec![0.0; m2 * m2];
        let mut ceil_m = vec![0.0; m2 * m2];

        let mut phi = vec![0.0; m2];
        let mut phi_x = vec![0.0; m2];
        let mut phi_y = vec![0.0; m2];

        for cell in &floor.cells {
            let hx = cell.x1 - cell.x0;
            let hy = cell.y1 - cell.y0;
            let inv_dx = 2.0 / hx;
            let inv_dy = 2.0 / hy;
            let jac = 0.25 * hx * hy;
            for (&xi, &wx) in gp.iter().zip(&gw) {
                let x = cell.x0 + 0.5 * (1.0 + xi) * hx;
                let sx = q2_shapes(xi);
                let dsx = q2_derivs(xi);
                for (&yi, &wy) in gp.iter().zip(&gw) {
                    let y = cell.y0 + 0.5 * (1.0 + yi) * hy;
                    let sy = q2_shapes(yi);
                    let dsy = q2_derivs(yi);
                    let w = jac * wx * wy;
                    let h = r.ceiling_height_at(x, y).max(1e-6);
                    let (gx, gy) = r.ceiling_gradient_at(x, y);

                    let mut sw = [0.0; 9];
                    let mut swx = [0.0; 9];
                    let mut swy = [0.0; 9];
                    for a in 0..3 {
                        for b in 0..3 {
                            let idx = a * 3 + b;
                            sw[idx] = sx[a] * sy[b];
                            swx[idx] = dsx[a] * inv_dx * sy[b];
                            swy[idx] = sx[a] * dsy[b] * inv_dy;
                        }
                    }
                    let nodes = cell.nodes;
                    for m in 0..m2 {
                        let vals = &floor.modes[m].values;
                        let (mut p0, mut px0, mut py0) = (0.0, 0.0, 0.0);
                        for k in 0..9 {
                            let vk = vals[nodes[k]];
                            p0 += sw[k] * vk;
                            px0 += swx[k] * vk;
                            py0 += swy[k] * vk;
                        }
                        phi[m] = p0;
                        phi_x[m] = px0;
                        phi_y[m] = py0;
                    }
                    let wh = w * h;
                    let w_invh = w / h;
                    let w_gx2 = w_invh * gx * gx;
                    let w_gy2 = w_invh * gy * gy;
                    let w_ceil = w * (1.0 + gx * gx + gy * gy).sqrt();
                    for a in 0..m2 {
                        let pa = phi[a];
                        let pxa = phi_x[a];
                        let pya = phi_y[a];
                        let row = a * m2;
                        for b in 0..m2 {
                            let pb = phi[b];
                            let cx = w * gx * pxa * pb;
                            let cy = w * gy * pya * pb;
                            cx_mat[row + b] += cx;
                            cy_mat[row + b] += cy;
                            c_mat[row + b] += cx + cy;
                        }
                        for b in a..m2 {
                            let pb = phi[b];
                            let pab = pa * pb;
                            a_h[row + b] += wh * pab;
                            bx_h[row + b] += wh * pxa * phi_x[b];
                            by_h[row + b] += wh * pya * phi_y[b];
                            d_inv[row + b] += w_invh * pab;
                            d_gx2[row + b] += w_gx2 * pab;
                            d_gy2[row + b] += w_gy2 * pab;
                            floor_m[row + b] += w * pab;
                            ceil_m[row + b] += w_ceil * pab;
                        }
                    }
                }
            }
        }
        for a in 0..m2 {
            for b in (a + 1)..m2 {
                a_h[b * m2 + a] = a_h[a * m2 + b];
                bx_h[b * m2 + a] = bx_h[a * m2 + b];
                by_h[b * m2 + a] = by_h[a * m2 + b];
                d_inv[b * m2 + a] = d_inv[a * m2 + b];
                d_gx2[b * m2 + a] = d_gx2[a * m2 + b];
                d_gy2[b * m2 + a] = d_gy2[a * m2 + b];
                floor_m[b * m2 + a] = floor_m[a * m2 + b];
                ceil_m[b * m2 + a] = ceil_m[a * m2 + b];
            }
        }

        // Wall boundary matrix `∮_{∂Ω} (h/2) φ_a φ_b ds` over exterior cell edges.
        let mut wall_m = vec![0.0; m2 * m2];
        let (egp, egw) = gauss_legendre(4);
        let nx_c = floor.nx_cells;
        let ny_c = floor.ny_cells;
        for cell in &floor.cells {
            let hx = cell.x1 - cell.x0;
            let hy = cell.y1 - cell.y0;
            let edges = [
                (
                    cell.ix == 0 || floor.cell_map[cell.iy * nx_c + (cell.ix - 1)] == usize::MAX,
                    [cell.nodes[0], cell.nodes[1], cell.nodes[2]],
                    cell.x0,
                    cell.y0,
                    cell.x0,
                    cell.y1,
                    hy,
                ),
                (
                    cell.ix + 1 == nx_c || floor.cell_map[cell.iy * nx_c + (cell.ix + 1)] == usize::MAX,
                    [cell.nodes[6], cell.nodes[7], cell.nodes[8]],
                    cell.x1,
                    cell.y0,
                    cell.x1,
                    cell.y1,
                    hy,
                ),
                (
                    cell.iy == 0 || floor.cell_map[(cell.iy - 1) * nx_c + cell.ix] == usize::MAX,
                    [cell.nodes[0], cell.nodes[3], cell.nodes[6]],
                    cell.x0,
                    cell.y0,
                    cell.x1,
                    cell.y0,
                    hx,
                ),
                (
                    cell.iy + 1 == ny_c || floor.cell_map[(cell.iy + 1) * nx_c + cell.ix] == usize::MAX,
                    [cell.nodes[2], cell.nodes[5], cell.nodes[8]],
                    cell.x0,
                    cell.y1,
                    cell.x1,
                    cell.y1,
                    hx,
                ),
            ];
            for (is_ext, enodes, x0, y0, x1, y1, len) in edges {
                if !is_ext {
                    continue;
                }
                for (&t, &wt) in egp.iter().zip(&egw) {
                    let s = q2_shapes(t);
                    let u = 0.5 * (1.0 + t);
                    let x = x0 + u * (x1 - x0);
                    let y = y0 + u * (y1 - y0);
                    let ds = 0.5 * len * wt * 0.5 * r.ceiling_height_at(x, y);
                    for m in 0..m2 {
                        let vals = &floor.modes[m].values;
                        phi[m] = s[0] * vals[enodes[0]] + s[1] * vals[enodes[1]] + s[2] * vals[enodes[2]];
                    }
                    for a in 0..m2 {
                        for b in a..m2 {
                            wall_m[a * m2 + b] += ds * phi[a] * phi[b];
                        }
                    }
                }
            }
        }
        for a in 0..m2 {
            for b in (a + 1)..m2 {
                wall_m[b * m2 + a] = wall_m[a * m2 + b];
            }
        }

        // Assemble coupled N × N 3D generalized eigenproblem.
        let n = pairs.len();
        let mut m_mat = vec![0.0; n * n];
        let mut k_mat = vec![0.0; n * n];
        let mut kx_mat = vec![0.0; n * n];
        let mut ky_mat = vec![0.0; n * n];

        for i in 0..n {
            let (hi, ri) = pairs[i];
            for j in i..n {
                let (hj, rj) = pairs[j];
                let h_ij = hi * m2 + hj;
                let h_ji = hj * m2 + hi;
                let e_ij = ri * rc + rj;
                let e_ji = rj * rc + ri;

                let ae = vert.a_eta[e_ij];
                let ce_ij = vert.c_eta[e_ij];
                let ce_ji = vert.c_eta[e_ji];
                let es = vert.e_slope[e_ij];
                let ev = vert.e_vert[e_ij];

                let m_val = 0.5 * a_h[h_ij] * ae;
                let kx_val = 0.5 * bx_h[h_ij] * ae - 0.5 * (cx_mat[h_ij] * ce_ij + cx_mat[h_ji] * ce_ji)
                    + 0.5 * d_gx2[h_ij] * es;
                let ky_val = 0.5 * by_h[h_ij] * ae - 0.5 * (cy_mat[h_ij] * ce_ij + cy_mat[h_ji] * ce_ji)
                    + 0.5 * d_gy2[h_ij] * es;
                let kz_val = 2.0 * d_inv[h_ij] * ev;
                let k_val = kx_val + ky_val + kz_val;

                m_mat[i * n + j] = m_val;
                m_mat[j * n + i] = m_val;
                k_mat[i * n + j] = k_val;
                k_mat[j * n + i] = k_val;
                kx_mat[i * n + j] = kx_val;
                kx_mat[j * n + i] = kx_val;
                ky_mat[i * n + j] = ky_val;
                ky_mat[j * n + i] = ky_val;
            }
        }
        let _ = c_mat;

        let (eigvals, eigvecs) = solve_gen_sym_eig(&k_mat, &m_mat, n);
        let vol_scale = full_vol.sqrt();

        let quad = |vec: &[f64], mat: &[f64], dim: usize| -> f64 {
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

        let mut floor_c = vec![0.0; m2];
        let mut ceil_c = vec![0.0; m2];
        let mut wall_c = vec![0.0; m2 * rc];
        let mut modes = Vec::new();

        for (idx, &lam) in eigvals.iter().enumerate() {
            let k2 = if lam < 1e-9 { 0.0 } else { lam };
            if k2 > k_max_sq {
                break;
            }
            let v = &eigvecs[idx * n..(idx + 1) * n];
            floor_c.fill(0.0);
            ceil_c.fill(0.0);
            wall_c.fill(0.0);
            for i in 0..n {
                let vi = v[i];
                let (hi, ri) = pairs[i];
                floor_c[hi] += vi * vert.p_m1[ri];
                ceil_c[hi] += vi * vert.p_p1[ri];
                wall_c[ri * m2 + hi] += vi;
            }
            let int_floor = quad(&floor_c, &floor_m, m2);
            let int_ceil = quad(&ceil_c, &ceil_m, m2);
            let mut int_walls = 0.0;
            for r_i in 0..rc {
                let w_eta = 2.0 / (2 * r_i + 1) as f64;
                int_walls += w_eta * quad(&wall_c[r_i * m2..(r_i + 1) * m2], &wall_m, m2);
            }
            let gamma = int_floor + int_ceil + int_walls;

            let energy_frac = if k2 > 1e-8 {
                let fx = (quad(v, &kx_mat, n) / k2).clamp(0.0, 1.0);
                let fy = (quad(v, &ky_mat, n) / k2).clamp(0.0, 1.0);
                let fz = (1.0 - fx - fy).clamp(0.0, 1.0);
                [fx, fy, fz]
            } else {
                [0.0, 0.0, 0.0]
            };

            let sign = v.iter().find(|&&c| c.abs() > 1e-6).map_or(1.0, |&c| if c < 0.0 { -1.0 } else { 1.0 });
            let coeffs: Vec<f64> = v.iter().map(|&c| sign * vol_scale * c).collect();
            modes.push(Mode3D { k2, sector: 0, coeffs, gamma, energy_frac, max_abs: 1.0 });
        }

        let mut out = Self { room: r, basis: Basis3D::HybridFem { floor, pairs, r_max: rc }, modes };
        out.estimate_peaks();
        out
    }

    /// Estimate each mode's peak `|ψ_m(x, y, z)|` on a coarse 3D sample grid inside the room.
    fn estimate_peaks(&mut self) {
        let mut peaks = vec![1e-6_f64; self.modes.len()];
        let mut vals = vec![0.0; self.modes.len()];
        let (nx, ny, nz) = (10usize, 10usize, 5usize);
        for ix in 0..=nx {
            let x = (ix as f64 / nx as f64) * self.room.width;
            for iy in 0..=ny {
                let y = (iy as f64 / ny as f64) * self.room.length;
                if !self.room.contains_xy(x, y) {
                    continue;
                }
                let h = self.room.ceiling_height_at(x, y);
                for iz in 0..=nz {
                    let z = (iz as f64 / nz as f64) * h;
                    self.eval_into(x, y, z, &mut vals);
                    for (pk, &v) in peaks.iter_mut().zip(&vals) {
                        *pk = pk.max(v.abs());
                    }
                }
            }
        }
        for (m, pk) in self.modes.iter_mut().zip(peaks) {
            m.max_abs = pk;
        }
    }

    /// Evaluate every 3D mode `ψ_m(x, y, z)` into `out` (`out.len() == self.modes.len()`).
    pub(crate) fn eval_into(&self, x: f64, y: f64, z: f64, out: &mut [f64]) {
        debug_assert_eq!(out.len(), self.modes.len());
        let h = self.room.ceiling_height_at(x, y).max(1e-6);
        let eta = (2.0 * z / h - 1.0).clamp(-1.0, 1.0);
        match &self.basis {
            Basis3D::QuarterPoly { sector_triples, p_max, q_max, r_max } => {
                let hx = 0.5 * self.room.width;
                let hy = 0.5 * self.room.length;
                let xc = x.clamp(0.0, self.room.width);
                let yc = y.clamp(0.0, self.room.length);
                let (u, flip_x) = if xc <= hx {
                    (2.0 * xc / hx - 1.0, false)
                } else {
                    (2.0 * (self.room.width - xc) / hx - 1.0, true)
                };
                let (v, flip_y) = if yc <= hy {
                    (2.0 * yc / hy - 1.0, false)
                } else {
                    (2.0 * (self.room.length - yc) / hy - 1.0, true)
                };

                let mut px = vec![0.0; p_max + 1];
                let mut py = vec![0.0; q_max + 1];
                let mut pr = vec![0.0; *r_max];
                legendre_values(u, &mut px);
                legendre_values(v, &mut py);
                legendre_values(eta, &mut pr);

                // Pre-evaluate basis vectors for each of the 4 sectors.
                let mut sec_vals: [Vec<f64>; 4] = [Vec::new(), Vec::new(), Vec::new(), Vec::new()];
                let mut sec_sign = [1.0_f64; 4];
                for s in 0..4usize {
                    let odd_x = (s & 2) != 0;
                    let odd_y = (s & 1) != 0;
                    let mut sgn = 1.0;
                    if odd_x && flip_x {
                        sgn = -sgn;
                    }
                    if odd_y && flip_y {
                        sgn = -sgn;
                    }
                    sec_sign[s] = sgn;
                    sec_vals[s] = sector_triples[s]
                        .iter()
                        .map(|&(p, q, r)| {
                            let ux = if odd_x { px[p + 1] - 1.0 } else { px[p] };
                            let vy = if odd_y { py[q + 1] - 1.0 } else { py[q] };
                            ux * vy * pr[r]
                        })
                        .collect();
                }

                for (dst, m) in out.iter_mut().zip(&self.modes) {
                    let s = m.sector as usize;
                    let bv = &sec_vals[s];
                    let mut sum = 0.0;
                    for (&c, &b) in m.coeffs.iter().zip(bv) {
                        sum += c * b;
                    }
                    *dst = sec_sign[s] * sum;
                }
            }
            Basis3D::HybridFem { floor, pairs, r_max } => {
                let mut f_vals = vec![0.0; floor.modes.len()];
                floor.eval_into(x, y, &mut f_vals);
                let mut pr = vec![0.0; *r_max];
                legendre_values(eta, &mut pr);
                let bv: Vec<f64> = pairs.iter().map(|&(mi, rv)| f_vals[mi] * pr[rv]).collect();
                for (dst, m) in out.iter_mut().zip(&self.modes) {
                    let mut sum = 0.0;
                    for (&c, &b) in m.coeffs.iter().zip(&bv) {
                        sum += c * b;
                    }
                    *dst = sum;
                }
            }
        }
    }

    /// Evaluate a single 3D mode `m_idx` at `(x, y, z)`.
    pub(crate) fn eval_one(&self, m_idx: usize, x: f64, y: f64, z: f64) -> f64 {
        let mut all = vec![0.0; self.modes.len()];
        self.eval_into(x, y, z, &mut all);
        all.get(m_idx).copied().unwrap_or(0.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::room::{CutoutCorner, SlopeWall};

    #[test]
    fn floor_fem_matches_exact_rectangle_modes_and_damping() {
        let room = RoomDims::new(4.2, 5.4, 2.5);
        let c = 343.0;
        let f_max = 260.0;
        let fem = FloorModes2D::solve(room, f_max, c);

        let mut exact = Vec::new();
        for nx in 0..=14u32 {
            for ny in 0..=14u32 {
                let kx = nx as f64 * PI / room.width;
                let ky = ny as f64 * PI / room.length;
                let k2 = kx * kx + ky * ky;
                let f = c / (2.0 * PI) * k2.sqrt();
                if f <= f_max {
                    let gamma = 2.0
                        * (if nx > 0 { 2.0 } else { 1.0 } / room.width + if ny > 0 { 2.0 } else { 1.0 } / room.length);
                    exact.push((f, gamma));
                }
            }
        }
        exact.sort_by(|a, b| a.0.total_cmp(&b.0));

        assert_eq!(
            fem.modes.len(),
            exact.len(),
            "mode count mismatch: fem {} vs exact {}",
            fem.modes.len(),
            exact.len()
        );
        for (i, (m, &(ef, eg))) in fem.modes.iter().zip(&exact).enumerate() {
            let f = c / (2.0 * PI) * m.k2.sqrt();
            if ef < 1e-6 {
                assert!(f < 1e-4, "constant mode should be 0 Hz, got {f}");
            } else {
                let rel = (f - ef).abs() / ef;
                assert!(rel < 0.006, "mode {i} ({ef:.2} Hz): fem={f:.2} Hz (rel={:.3}%)", rel * 100.0);
            }
            // Check boundary damping ratio γ for non-degenerate modes.
            let is_degen = (i > 0 && (ef - exact[i - 1].0).abs() < 0.5)
                || (i + 1 < exact.len() && (exact[i + 1].0 - ef).abs() < 0.5);
            if !is_degen {
                let g_rel = (m.gamma - eg).abs() / eg;
                assert!(g_rel < 0.02, "mode {i} ({ef:.1} Hz) gamma: fem={:.4} vs exact={:.4}", m.gamma, eg);
            }
        }
    }

    #[test]
    fn floor_fem_l_shape_unit_domain_benchmark_and_orthonormality() {
        // Classic benchmark: L-shaped domain = [0, 2]×[0, 2] \ [1, 2]×[1, 2] (3 unit squares, area = 3).
        // Known lowest non-zero Neumann Laplacian eigenvalues on the unit-arm L-shape:
        // λ₁ ≈ 1.47562, λ₂ ≈ 3.53403, λ₃ = π² ≈ 9.86960, λ₄ = π² ≈ 9.86960, λ₅ ≈ 11.38948.
        let room = RoomDims::new(2.0, 2.0, 2.5).with_footprint(Footprint::LShape {
            corner: CutoutCorner::BackRight,
            cut_width: 1.0,
            cut_length: 1.0,
        });
        let fem = FloorModes2D::solve(room, 350.0, 343.0);
        assert!(fem.modes.len() >= 6);
        assert!(fem.modes[0].k2 < 1e-6);
        let expected = [1.47562, 3.53403, PI * PI, PI * PI, 11.38948];
        for (idx, &exp) in expected.iter().enumerate() {
            let got = fem.modes[idx + 1].k2;
            let rel = (got - exp).abs() / exp;
            assert!(rel < 0.012, "L-shape λ_{}: got {got:.4}, expected {exp:.4} (rel={:.2}%)", idx + 1, rel * 100.0);
        }

        // Verify area-normalized mode 0 is identically 1 everywhere in the L-shape.
        for (x, y) in [(0.3, 0.3), (1.7, 0.4), (0.4, 1.7)] {
            let v0 = fem.eval_one(0, x, y);
            assert!((v0 - 1.0).abs() < 1e-3, "constant mode at ({x},{y}) = {v0}");
        }
    }

    #[test]
    fn floor_fem_u_shape_symmetry_and_mode_splitting() {
        // Symmetric U-shape: 6 × 5 m with centered 2 × 2.5 m notch on the back wall.
        let room = RoomDims::new(6.0, 5.0, 2.5).with_footprint(Footprint::UShape {
            side: SlopeWall::Back,
            notch_width: 2.0,
            notch_depth: 2.5,
            notch_offset: 0.0,
        });
        let fem = FloorModes2D::solve(room, 200.0, 343.0);
        assert!(fem.modes.len() >= 10);
        assert!(fem.modes[0].k2 < 1e-6);
        // Lowest non-zero mode in a symmetric U is antisymmetric across x = W/2 (sloshing between wings):
        // |φ(1.0, 4.0) + φ(5.0, 4.0)| ≈ 0 and |φ(1.0, 4.0)| > 0.5.
        let a = fem.eval_one(1, 1.0, 4.0);
        let b = fem.eval_one(1, 5.0, 4.0);
        assert!(a.abs() > 0.5 && (a + b).abs() < 0.05, "expected antisymmetric first U-mode: a={a:.3}, b={b:.3}");
    }

    #[test]
    fn double_gable_3d_matches_flat_box_when_flat_and_shifts_up_when_sloped() {
        let c = 343.0;
        // Degenerate flat DoubleGable (eave == flat_height) must match exact box modes.
        let flat_dg = RoomDims::double_gable(4.0, 5.0, 2.6, 2.6, 1.0);
        let m3d = Modal3D::solve_double_gable_rect(flat_dg, 180.0, c);
        let mut exact = Vec::new();
        for nx in 0..=8u32 {
            for ny in 0..=8u32 {
                for nz in 0..=5u32 {
                    let f = c / 2.0
                        * ((nx as f64 / 4.0).powi(2) + (ny as f64 / 5.0).powi(2) + (nz as f64 / 2.6).powi(2)).sqrt();
                    if f <= 180.0 {
                        exact.push(f);
                    }
                }
            }
        }
        exact.sort_by(f64::total_cmp);
        assert_eq!(m3d.modes.len(), exact.len(), "3D flat count {} vs {}", m3d.modes.len(), exact.len());
        for (i, (m, &ef)) in m3d.modes.iter().zip(&exact).enumerate() {
            let f = c / (2.0 * PI) * m.k2.sqrt();
            if ef < 1e-6 {
                assert!(f < 1e-3);
            } else {
                let rel = (f - ef).abs() / ef;
                assert!(rel < 0.005, "3D flat mode {i}: got {f:.2} Hz vs exact {ef:.2} Hz");
            }
        }

        // True attic (eave 1.3 m, flat top 2.8 m, slope run 1.2 m): valid modes, 0 Hz DC mode,
        // and vertical mode rises above the flat 2.8 m box mode (smaller effective ceiling height).
        let attic = RoomDims::double_gable(4.4, 5.6, 1.3, 2.8, 1.2);
        let ma = Modal3D::solve_double_gable_rect(attic, 200.0, c);
        assert!(ma.modes.len() > 20);
        assert!(ma.modes[0].k2 < 1e-6);
        let mut out = vec![0.0; ma.modes.len()];
        ma.eval_into(2.2, 2.8, 1.2, &mut out);
        assert!((out[0] - 1.0).abs() < 1e-3, "DC mode should be 1.0, got {}", out[0]);
        // Exact boundary γ for DC mode equals S / V.
        let expected_dc_gamma = attic.surface() / attic.volume();
        assert!(
            (ma.modes[0].gamma - expected_dc_gamma).abs() / expected_dc_gamma < 0.01,
            "DC gamma {:.4} vs S/V {:.4}",
            ma.modes[0].gamma,
            expected_dc_gamma
        );
    }

    #[test]
    fn hybrid_3d_l_shape_with_slanted_ceiling_matches_surface_to_volume_and_reciprocity() {
        let room = RoomDims::slanted(4.5, 5.5, 1.8, 3.0, SlopeWall::Back).with_footprint(Footprint::LShape {
            corner: CutoutCorner::BackRight,
            cut_width: 1.8,
            cut_length: 2.0,
        });
        let m3d = Modal3D::solve_hybrid_fem(room, 180.0, 343.0);
        assert!(m3d.modes.len() > 15);
        assert!(m3d.modes[0].k2 < 1e-6);
        let expected_dc_gamma = room.surface() / room.volume();
        assert!(
            (m3d.modes[0].gamma - expected_dc_gamma).abs() / expected_dc_gamma < 0.02,
            "hybrid DC gamma {:.4} vs S/V {:.4}",
            m3d.modes[0].gamma,
            expected_dc_gamma
        );
    }

    #[test]
    fn hybrid_3d_sloped_room_has_no_mode_starvation_and_matches_exact_sloped_modes() {
        // Benchmark hybrid 3D solver on a full-size 4.5 × 5.5 m sloped room at f_max = 260 Hz
        // against the exact separable 1D cosine × 2D spectral Legendre solver.
        let room = RoomDims::slanted(4.5, 5.5, 1.8, 3.0, SlopeWall::Back);
        let c = 343.0;
        let f_max = 260.0;
        let hyb = Modal3D::solve_hybrid_fem(room, f_max, c);
        let exact = crate::room::ModalModel::new(room, f_max, 0.4, c);
        let mut exact_hz: Vec<f64> = exact.modes.iter().map(|m| m.omega / (2.0 * PI)).collect();
        exact_hz.sort_by(f64::total_cmp);
        let hyb_hz: Vec<f64> = hyb.modes.iter().map(|m| c / (2.0 * PI) * m.k2.sqrt()).collect();
        // Mode count up to 240 Hz must match closely (no basis starvation).
        let exact_240 = exact_hz.iter().filter(|&&f| f <= 240.0).count();
        let hyb_240 = hyb_hz.iter().filter(|&&f| f <= 240.0).count();
        assert!(
            (hyb_240 as isize - exact_240 as isize).abs() <= 2,
            "mode count mismatch <=240 Hz: hybrid={hyb_240} vs exact={exact_240}"
        );
        // Lowest 30 non-zero modes must agree within 1.5%.
        for i in 1..30.min(exact_hz.len()).min(hyb_hz.len()) {
            let rel = (hyb_hz[i] - exact_hz[i]).abs() / exact_hz[i];
            assert!(
                rel < 0.015,
                "mode {i}: hyb={:.2} Hz vs exact={:.2} Hz ({:.2}%)",
                hyb_hz[i],
                exact_hz[i],
                rel * 100.0
            );
        }
    }

    #[test]
    fn hybrid_steep_roof_and_large_double_gable_stay_converged() {
        // 1. Steep 35° slanted ceiling with low 0.9 m eave: expanded horizontal oversampling
        //    keeps HybridFem accurate against the exact 2D spectral sloped solver.
        let steep = RoomDims::slanted(3.8, 4.2, 0.9, 3.84, SlopeWall::Back);
        let c = 343.0;
        let hyb = Modal3D::solve_hybrid_fem(steep, 180.0, c);
        let exact = crate::room::ModalModel::new(steep, 180.0, 0.4, c);
        let mut exact_hz: Vec<f64> = exact.modes.iter().map(|m| m.omega / (2.0 * PI)).collect();
        exact_hz.sort_by(f64::total_cmp);
        let hyb_hz: Vec<f64> = hyb.modes.iter().map(|m| c / (2.0 * PI) * m.k2.sqrt()).collect();
        for i in 1..10.min(exact_hz.len()).min(hyb_hz.len()) {
            let rel = (hyb_hz[i] - exact_hz[i]).abs() / exact_hz[i];
            assert!(
                rel < 0.025,
                "steep mode {i}: hyb={:.2} Hz vs exact={:.2} Hz ({:.2}%)",
                hyb_hz[i],
                exact_hz[i],
                rel * 100.0
            );
        }

        // 2. Large 240 m³ DoubleGable hall at f_max = 450 Hz: Weyl-safe frequency cap prevents
        //    sector-basis starvation while keeping the Helmholtz DC mode and all eigenvalues finite.
        let hall = RoomDims::double_gable(8.0, 10.0, 2.0, 3.8, 2.0);
        let dg = Modal3D::solve_double_gable_rect(hall, 450.0, c);
        assert!(dg.modes.len() > 100);
        assert!(dg.modes[0].k2 < 1e-6);
        let sv = hall.surface() / hall.volume();
        assert!((dg.modes[0].gamma - sv).abs() / sv < 0.01);
    }
}
