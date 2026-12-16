//! Équation de Black-Scholes par différences finies (Crank-Nicolson).
//!
//! On résout en log-prix x = ln S et en temps restant τ :
//!     V_τ = ½σ² V_xx + (r - q - ½σ²) V_x - r V,      V(x, 0) = payoff(eˣ).
//! Le coefficient est constant en x : grille uniforme, spot exactement sur un nœud.
//!
//! * **Crank-Nicolson** (θ = ½) : ordre 2 en temps et en espace.
//! * **Démarrage de Rannacher** : le payoff a un point anguleux en K, que CN seul
//!   propage en oscillations parasites (visibles sur le gamma). Les deux premiers
//!   pas sont remplacés par quatre demi-pas d'Euler implicite, qui les amortissent.
//! * **Américain** : à chaque pas, problème de complémentarité linéaire
//!   V ≥ payoff, résolu par **PSOR** (Gauss-Seidel sur-relaxé projeté).
//! * Grecques lues sur la grille : delta, gamma (en espace), thêta (dernier pas).

use crate::model::{Exercise, Market, OptionKind, Vanilla};

/// Taille de la grille.
#[derive(Clone, Copy, Debug)]
pub struct Grid {
    /// Nombre d'intervalles en espace (pair).
    pub space: usize,
    /// Nombre de pas de temps.
    pub time: usize,
    /// Solveur du problème de complémentarité (américain seulement).
    pub solver: AmericanSolver,
}

/// Solveur de l'obstacle V ≥ payoff à chaque pas de temps.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AmericanSolver {
    /// Méthode directe de Brennan-Schwartz (1977) : une élimination de Gauss dans
    /// le bon sens puis une substitution projetée. Exacte pour un put (zone
    /// d'exercice en bas de grille) ou un call (en haut). O(n) par pas.
    #[default]
    BrennanSchwartz,
    /// Gauss-Seidel sur-relaxé projeté : itératif, général, plus lent.
    Psor,
}

impl Default for Grid {
    fn default() -> Self {
        Self {
            space: 400,
            time: 400,
            solver: AmericanSolver::default(),
        }
    }
}

impl Grid {
    pub fn new(space: usize, time: usize) -> Self {
        Self {
            space,
            time,
            ..Self::default()
        }
    }
}

#[derive(Clone, Copy, Debug, serde::Serialize)]
pub struct PdeResult {
    pub price: f64,
    pub delta: f64,
    pub gamma: f64,
    /// Thêta par an.
    pub theta: f64,
    /// Itérations PSOR cumulées (0 en européen).
    pub psor_iterations: usize,
}

pub fn price(opt: &Vanilla, m: &Market, grid: Grid) -> PdeResult {
    let n_x = grid.space + grid.space % 2; // pair : le spot est au nœud central
    let n_t = grid.time.max(2);
    let (r, q, sig) = (m.rate, m.div_yield, m.vol);
    let t = opt.expiry;
    let american = opt.exercise == Exercise::American;

    // Domaine : ±5 écarts-types autour du spot, élargi pour contenir le strike.
    let x0 = m.spot.ln();
    let half = 5.0 * sig * t.sqrt() + (opt.strike / m.spot).ln().abs();
    let dx = 2.0 * half / n_x as f64;
    let mid = n_x / 2;
    let s: Vec<f64> = (0..=n_x)
        .map(|j| (x0 + (j as f64 - mid as f64) * dx).exp())
        .collect();
    let payoff: Vec<f64> = s.iter().map(|&si| opt.payoff(si)).collect();

    let nu = r - q - 0.5 * sig * sig;
    let a = 0.5 * sig * sig / (dx * dx) - nu / (2.0 * dx);
    let b = -sig * sig / (dx * dx) - r;
    let c = 0.5 * sig * sig / (dx * dx) + nu / (2.0 * dx);

    let boundary = |tau: f64| -> (f64, f64) {
        let (s0, sm) = (s[0], s[n_x]);
        let (dq, dr) = ((-q * tau).exp(), (-r * tau).exp());
        match (opt.kind, american) {
            (OptionKind::Call, false) => (0.0, sm * dq - opt.strike * dr),
            (OptionKind::Call, true) => (0.0, (sm - opt.strike).max(sm * dq - opt.strike * dr)),
            (OptionKind::Put, false) => (opt.strike * dr - s0 * dq, 0.0),
            (OptionKind::Put, true) => ((opt.strike - s0).max(opt.strike * dr - s0 * dq), 0.0),
        }
    };

    let mut v = payoff.clone();
    let mut prev = v.clone();
    let mut tau = 0.0;
    let mut psor_iterations = 0;
    let dt_full = t / n_t as f64;

    // Plan des pas : 4 demi-pas implicites (Rannacher) puis CN.
    let mut steps: Vec<(f64, f64)> = vec![(0.5 * dt_full, 1.0); 4];
    steps.extend(std::iter::repeat_n((dt_full, 0.5), n_t - 2));

    let n_in = n_x - 1;
    let mut lower = vec![0.0; n_in];
    let mut diag = vec![0.0; n_in];
    let mut upper = vec![0.0; n_in];
    let mut rhs = vec![0.0; n_in];

    for (k, &(dt, theta)) in steps.iter().enumerate() {
        if k == steps.len() - 1 {
            prev.copy_from_slice(&v);
        }
        tau += dt;
        let (bl, br) = boundary(tau);
        let e = 1.0 - theta;
        for i in 0..n_in {
            let j = i + 1;
            rhs[i] = v[j] + e * dt * (a * v[j - 1] + b * v[j] + c * v[j + 1]);
            lower[i] = -theta * dt * a;
            diag[i] = 1.0 - theta * dt * b;
            upper[i] = -theta * dt * c;
        }
        rhs[0] += theta * dt * a * bl;
        rhs[n_in - 1] += theta * dt * c * br;

        if american && grid.solver == AmericanSolver::Psor {
            psor_iterations += psor(&lower, &diag, &upper, &rhs, &payoff[1..n_x], &mut v[1..n_x]);
        } else if american {
            let low = opt.kind == OptionKind::Put;
            brennan_schwartz(&lower, &diag, &upper, &mut rhs, &payoff[1..n_x], low);
            v[1..n_x].copy_from_slice(&rhs);
        } else {
            thomas(&lower, &diag, &upper, &mut rhs);
            v[1..n_x].copy_from_slice(&rhs);
        }
        v[0] = bl;
        v[n_x] = br;
    }

    let (vm, v0, vp) = (v[mid - 1], v[mid], v[mid + 1]);
    let dv_dx = (vp - vm) / (2.0 * dx);
    let d2v_dx2 = (vp - 2.0 * v0 + vm) / (dx * dx);
    let spot = m.spot;
    PdeResult {
        price: v0,
        delta: dv_dx / spot,
        gamma: (d2v_dx2 - dv_dx) / (spot * spot),
        theta: -(v0 - prev[mid]) / dt_full,
        psor_iterations,
    }
}

/// Système tridiagonal par l'algorithme de Thomas ; la solution remplace `d`.
fn thomas(a: &[f64], b: &[f64], c: &[f64], d: &mut [f64]) {
    let n = d.len();
    let mut cp = vec![0.0; n];
    cp[0] = c[0] / b[0];
    d[0] /= b[0];
    for i in 1..n {
        let den = b[i] - a[i] * cp[i - 1];
        cp[i] = c[i] / den;
        d[i] = (d[i] - a[i] * d[i - 1]) / den;
    }
    for i in (0..n - 1).rev() {
        d[i] -= cp[i] * d[i + 1];
    }
}

/// Brennan-Schwartz : résout A·x = d sous x ≥ floor, solution dans `d`.
/// `exercise_low` : zone d'exercice en bas de grille (put) -> on élimine la
/// sur-diagonale de haut en bas puis on substitue de bas en haut en projetant ;
/// sinon (call) élimination classique puis remontée projetée.
fn brennan_schwartz(
    a: &[f64],
    b: &[f64],
    c: &[f64],
    d: &mut [f64],
    floor: &[f64],
    exercise_low: bool,
) {
    let n = d.len();
    let mut bp = b.to_vec();
    if exercise_low {
        for i in (0..n - 1).rev() {
            let m = c[i] / bp[i + 1];
            bp[i] -= m * a[i + 1];
            d[i] -= m * d[i + 1];
        }
        d[0] = (d[0] / bp[0]).max(floor[0]);
        for i in 1..n {
            d[i] = ((d[i] - a[i] * d[i - 1]) / bp[i]).max(floor[i]);
        }
    } else {
        for i in 1..n {
            let m = a[i] / bp[i - 1];
            bp[i] -= m * c[i - 1];
            d[i] -= m * d[i - 1];
        }
        d[n - 1] = (d[n - 1] / bp[n - 1]).max(floor[n - 1]);
        for i in (0..n - 1).rev() {
            d[i] = ((d[i] - c[i] * d[i + 1]) / bp[i]).max(floor[i]);
        }
    }
}

/// PSOR : résout A·x = rhs sous la contrainte x ≥ floor (complémentarité).
/// `x` contient en entrée la solution du pas précédent (bon point de départ).
fn psor(a: &[f64], b: &[f64], c: &[f64], rhs: &[f64], floor: &[f64], x: &mut [f64]) -> usize {
    const OMEGA: f64 = 1.4;
    const TOL: f64 = 1e-10;
    let n = x.len();
    for (xi, &fi) in x.iter_mut().zip(floor) {
        *xi = xi.max(fi);
    }
    for it in 1..=10_000 {
        let mut err: f64 = 0.0;
        for i in 0..n {
            let left = if i > 0 { a[i] * x[i - 1] } else { 0.0 };
            let right = if i + 1 < n { c[i] * x[i + 1] } else { 0.0 };
            let gs = (rhs[i] - left - right) / b[i];
            let new = (x[i] + OMEGA * (gs - x[i])).max(floor[i]);
            err = err.max((new - x[i]).abs());
            x[i] = new;
        }
        if err < TOL {
            return it;
        }
    }
    10_000
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{bs, tree};

    #[test]
    fn europeenne_contre_black_scholes() {
        let m = Market {
            spot: 100.0,
            rate: 0.05,
            div_yield: 0.02,
            vol: 0.25,
        };
        for kind in [OptionKind::Call, OptionKind::Put] {
            for k in [80.0, 100.0, 125.0] {
                let r = price(&Vanilla::european(kind, k, 1.0), &m, Grid::new(600, 300));
                let g = bs::greeks(kind, &m, k, 1.0);
                assert!(
                    (r.price - g.price).abs() < 2e-3,
                    "{kind:?} K={k} prix {} vs {}",
                    r.price,
                    g.price
                );
                assert!((r.delta - g.delta).abs() < 1e-3, "{kind:?} K={k} delta");
                assert!((r.gamma - g.gamma).abs() < 1e-4, "{kind:?} K={k} gamma");
                assert!(
                    (r.theta - g.theta).abs() < 2e-2,
                    "{kind:?} K={k} theta {} vs {}",
                    r.theta,
                    g.theta
                );
            }
        }
    }

    #[test]
    fn convergence_d_ordre_deux() {
        // Diviser le pas par 2 divise l'erreur par ~4.
        let m = Market {
            spot: 100.0,
            rate: 0.05,
            div_yield: 0.0,
            vol: 0.2,
        };
        let opt = Vanilla::european(OptionKind::Call, 100.0, 1.0);
        let exact = bs::price(OptionKind::Call, &m, 100.0, 1.0);
        let e1 = (price(&opt, &m, Grid::new(100, 100)).price - exact).abs();
        let e2 = (price(&opt, &m, Grid::new(200, 200)).price - exact).abs();
        assert!(e1 / e2 > 3.0, "ratio {}", e1 / e2);
    }

    #[test]
    fn brennan_schwartz_egale_psor() {
        let m = Market {
            spot: 100.0,
            rate: 0.06,
            div_yield: 0.03,
            vol: 0.3,
        };
        for kind in [OptionKind::Put, OptionKind::Call] {
            let opt = Vanilla::american(kind, 100.0, 1.0);
            let bs = price(&opt, &m, Grid::new(300, 200));
            let ps = price(
                &opt,
                &m,
                Grid {
                    solver: AmericanSolver::Psor,
                    ..Grid::new(300, 200)
                },
            );
            assert!(
                (bs.price - ps.price).abs() < 1e-7,
                "{kind:?} {} vs {}",
                bs.price,
                ps.price
            );
            assert!(ps.psor_iterations > 0 && bs.psor_iterations == 0);
        }
    }

    #[test]
    fn put_americain_contre_arbre() {
        let m = Market {
            spot: 50.0,
            rate: 0.10,
            div_yield: 0.0,
            vol: 0.40,
        };
        let opt = Vanilla::american(OptionKind::Put, 50.0, 5.0 / 12.0);
        let p = price(&opt, &m, Grid::new(800, 400)).price;
        let t = tree::price_smoothed(&opt, &m, 4000);
        assert!((p - t).abs() < 2e-3, "EDP {p} vs arbre {t}");
    }
}
