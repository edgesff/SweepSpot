//! Ranking positions honestly: scores with error bars, ties, and the winner's curse.
//!
//! Every measured score is a noisy estimate. Two positions 1.3 points apart are usually *not*
//! different — re-measure the same position without touching anything and the score moves by
//! about that much (background noise, the mic cable, a fridge switching on, air movement). So
//! the ranking here
//!
//! - estimates the noise of one take from the evidence the session collects: the two reference
//!   sweeps inside every run, repeated takes of the same position, and speakers the user did
//!   not move between takes (their scores should not change), pooled with a conservative prior;
//! - gives every position σ = σ_take / √(repeats per mic point);
//! - computes P(best) per position by Monte-Carlo over those errors;
//! - calls the top a *tie* unless the leader's lead exceeds ~1.65 σ of the difference, and
//! - remembers that the maximum of noisy scores is biased upward (the winner's curse): a
//!   position that wins by a hair on one take is suggested for a repeat before it is crowned.

use crate::rng::Rng;

/// Prior noise of one take's score (points) and its weight in pseudo-observations.
pub const PRIOR_SIGMA: f64 = 1.5;
pub const PRIOR_WEIGHT: f64 = 3.0;

/// z for "clearly ahead" (one-sided 95 %).
pub const Z_CLEAR: f64 = 1.645;

/// One noise observation: an estimate of the standard deviation of one take's score.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NoiseSample {
    pub sigma: f64,
    /// Degrees of freedom it carries (1 for a difference of two values).
    pub weight: f64,
}

/// Pool noise samples with the prior: σ² = (w₀σ₀² + Σ wᵢσᵢ²) / (w₀ + Σ wᵢ).
pub fn pooled_sigma(samples: &[NoiseSample]) -> f64 {
    let (num, den) = samples
        .iter()
        .filter(|s| s.sigma.is_finite() && s.weight > 0.0)
        .fold((PRIOR_WEIGHT * PRIOR_SIGMA * PRIOR_SIGMA, PRIOR_WEIGHT), |(n, d), s| {
            (n + s.weight * s.sigma.min(25.0).powi(2), d + s.weight)
        });
    (num / den).sqrt()
}

/// σ of one take from two takes that should agree: |a − b| / √2, one degree of freedom.
pub fn from_pair(a: f64, b: f64) -> NoiseSample {
    NoiseSample { sigma: (a - b).abs() / std::f64::consts::SQRT_2, weight: 1.0 }
}

/// σ of one take from n ≥ 2 takes that should agree (sample std, n − 1 degrees of freedom).
pub fn from_repeats(scores: &[f64]) -> Option<NoiseSample> {
    let n = scores.len();
    if n < 2 {
        return None;
    }
    let m = scores.iter().sum::<f64>() / n as f64;
    let var = scores.iter().map(|s| (s - m).powi(2)).sum::<f64>() / (n - 1) as f64;
    Some(NoiseSample { sigma: var.sqrt(), weight: (n - 1) as f64 })
}

/// A position as the ranking sees it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Candidate {
    pub score: f64,
    /// Takes per mic point (≥ 1; used to decide whether to suggest a repeat).
    pub repeats: f64,
    /// Number of distinct mic points averaged into `score` (≥ 1; random take noise averages down
    /// across all `repeats * points` independent takes).
    pub points: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// Ahead by more than the noise.
    ClearBest,
    /// Ahead, but within the noise of the runner-up(s).
    Tied,
    /// Not the leader.
    Behind,
    /// The only position so far.
    Only,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Ranked {
    /// Index of the leader (highest score).
    pub leader: usize,
    /// σ of each position's score.
    pub sigma: Vec<f64>,
    /// Probability that each position is truly the best (sums to 1).
    pub p_best: Vec<f64>,
    pub verdict: Vec<Verdict>,
    /// Positions statistically tied with the leader (leader included).
    pub tied: Vec<usize>,
    /// The leader's lead over the runner-up, points.
    pub lead: f64,
    /// σ of that lead.
    pub lead_sigma: f64,
    /// The leader has a single take per point and is within the noise: worth a repeat.
    pub suggest_repeat: bool,
}

/// Rank candidates given the noise of one take. `seed` makes P(best) deterministic.
pub fn rank(cands: &[Candidate], sigma_take: f64, seed: u64) -> Option<Ranked> {
    if cands.is_empty() {
        return None;
    }
    let sigma: Vec<f64> = cands
        .iter()
        .map(|c| {
            let eff_takes = c.repeats.max(1.0) * c.points.max(1) as f64;
            sigma_take / eff_takes.sqrt()
        })
        .collect();
    let leader = (0..cands.len()).max_by(|&a, &b| cands[a].score.total_cmp(&cands[b].score).then(b.cmp(&a)))?;
    if cands.len() == 1 {
        return Some(Ranked {
            leader,
            sigma,
            p_best: vec![1.0],
            verdict: vec![Verdict::Only],
            tied: vec![0],
            lead: 0.0,
            lead_sigma: 0.0,
            suggest_repeat: false,
        });
    }
    // Monte-Carlo P(best).
    const DRAWS: usize = 4000;
    let mut rng = Rng::new(seed ^ 0x5eed);
    let mut wins = vec![0usize; cands.len()];
    for _ in 0..DRAWS {
        let mut best = (0, f64::NEG_INFINITY);
        for (i, c) in cands.iter().enumerate() {
            let v = c.score + sigma[i] * rng.gaussian();
            if v > best.1 {
                best = (i, v);
            }
        }
        wins[best.0] += 1;
    }
    let p_best: Vec<f64> = wins.iter().map(|w| *w as f64 / DRAWS as f64).collect();

    let tied: Vec<usize> = (0..cands.len())
        .filter(|&i| {
            i == leader || {
                let d = cands[leader].score - cands[i].score;
                d < Z_CLEAR * (sigma[leader].powi(2) + sigma[i].powi(2)).sqrt()
            }
        })
        .collect();
    let runner =
        (0..cands.len()).filter(|&i| i != leader).max_by(|&a, &b| cands[a].score.total_cmp(&cands[b].score))?;
    let lead = cands[leader].score - cands[runner].score;
    let lead_sigma = (sigma[leader].powi(2) + sigma[runner].powi(2)).sqrt();
    let verdict = (0..cands.len())
        .map(|i| {
            if i == leader {
                if tied.len() > 1 {
                    Verdict::Tied
                } else {
                    Verdict::ClearBest
                }
            } else if tied.contains(&i) {
                Verdict::Tied
            } else {
                Verdict::Behind
            }
        })
        .collect();
    let suggest_repeat = tied.len() > 1 && cands[leader].repeats < 1.5;
    Some(Ranked { leader, sigma, p_best, verdict, tied, lead, lead_sigma, suggest_repeat })
}

/// Mic points every position has been measured at (the fair basis for comparing them).
pub fn common_points(sets: &[Vec<usize>]) -> Vec<usize> {
    let Some(first) = sets.first() else { return Vec::new() };
    let mut out: Vec<usize> = first.iter().copied().filter(|p| sets.iter().all(|s| s.contains(p))).collect();
    out.sort_unstable();
    out.dedup();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pooling_moves_from_the_prior_toward_the_data() {
        assert!((pooled_sigma(&[]) - PRIOR_SIGMA).abs() < 1e-12);
        let quiet: Vec<NoiseSample> = (0..30).map(|_| NoiseSample { sigma: 0.3, weight: 1.0 }).collect();
        let s = pooled_sigma(&quiet);
        assert!(s < 0.6 && s > 0.3, "{s}");
        let r = from_repeats(&[70.0, 72.0, 71.0]).unwrap();
        assert!((r.sigma - 1.0).abs() < 1e-12 && r.weight == 2.0);
        assert!((from_pair(70.0, 72.0).sigma - 2f64.sqrt()).abs() < 1e-12);
    }

    #[test]
    fn close_scores_are_a_tie_and_clear_leads_are_not() {
        let one = |s| Candidate { score: s, repeats: 1.0, points: 1 };
        let r = rank(&[one(71.0), one(70.0), one(60.0)], 1.5, 1).unwrap();
        assert_eq!(r.leader, 0);
        assert_eq!(r.verdict, vec![Verdict::Tied, Verdict::Tied, Verdict::Behind]);
        assert!(r.suggest_repeat);
        assert!(r.p_best[0] > r.p_best[1] && r.p_best[2] < 0.01, "{:?}", r.p_best);
        assert!((r.p_best.iter().sum::<f64>() - 1.0).abs() < 1e-9);
        let r = rank(&[one(78.0), one(70.0)], 1.5, 1).unwrap();
        assert_eq!(r.verdict[0], Verdict::ClearBest);
        assert!(r.p_best[0] > 0.99);
        // Repeats shrink the error bars: 2.5 points with 4 repeats each is clear.
        let four = |s| Candidate { score: s, repeats: 4.0, points: 1 };
        let r = rank(&[four(72.5), four(70.0)], 1.5, 1).unwrap();
        assert_eq!(r.verdict[0], Verdict::ClearBest);
        assert_eq!(rank(&[one(50.0)], 1.5, 1).unwrap().verdict, vec![Verdict::Only]);
        // Multi-point averages also average down random single-take noise by 1/√points while
        // still suggesting a repeat when each point has only 1 take and candidates are tied.
        let five_pts = |s| Candidate { score: s, repeats: 1.0, points: 5 };
        let r_mp = rank(&[five_pts(72.0), five_pts(70.0)], 1.5, 1).unwrap();
        assert!((r_mp.sigma[0] - 1.5 / 5.0_f64.sqrt()).abs() < 1e-12);
        assert_eq!(r_mp.verdict[0], Verdict::ClearBest);
    }

    #[test]
    fn common_point_set() {
        assert_eq!(common_points(&[vec![0, 1, 2], vec![2, 0], vec![0, 2, 4]]), vec![0, 2]);
        assert!(common_points(&[]).is_empty());
    }
}
