//! Monte Carlo sous Black-Scholes : européennes et asiatiques arithmétiques.
//!
//! Réduction de variance :
//! * **variables antithétiques** : chaque tirage Z est apparié à -Z ;
//! * **variable de contrôle** : on corrige l'estimateur par une variable de
//!   moyenne connue, avec le coefficient optimal β = Cov(Y,X)/Var(X) estimé sur
//!   l'échantillon. Européenne : X = S_T actualisé (E = S·e^{-qT}). Asiatique
//!   arithmétique : X = asiatique GÉOMÉTRIQUE, de prix fermé (Kemna-Vorst), très
//!   corrélée à l'arithmétique -> gain de variance de deux ordres de grandeur.
//!
//! Parallélisme : les chemins sont découpés en blocs de taille fixe, chaque bloc
//! a son propre flux aléatoire dérivé de (graine, numéro de bloc). Le résultat est
//! donc **identique quel que soit le nombre de threads** (seul l'ordre de somme
//! des blocs, fixé, intervient).

use rayon::prelude::*;
use serde::Serialize;

use crate::math::norm_cdf;
use crate::model::{Market, OptionKind};
use crate::rng::Xoshiro256pp;

/// Paires antithétiques par bloc parallèle.
const BLOCK: usize = 1 << 14;

/// Configuration d'une simulation.
#[derive(Clone, Copy, Debug)]
pub struct McConfig {
    /// Nombre de chemins (arrondi au nombre pair supérieur : paires antithétiques).
    pub paths: usize,
    pub seed: u64,
    pub control_variate: bool,
}

impl Default for McConfig {
    fn default() -> Self {
        Self {
            paths: 1_000_000,
            seed: 42,
            control_variate: true,
        }
    }
}

/// Estimation Monte Carlo : prix, erreur standard, et IC à 95 %.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct McResult {
    pub price: f64,
    pub std_error: f64,
    pub paths: usize,
    /// Coefficient β de la variable de contrôle (0 si désactivée).
    pub beta: f64,
    /// Variance de l'estimateur sans contrôle / avec : gain de la variable de contrôle.
    pub variance_ratio: f64,
}

impl McResult {
    pub fn ci95(&self) -> (f64, f64) {
        (
            self.price - 1.96 * self.std_error,
            self.price + 1.96 * self.std_error,
        )
    }
}

/// Sommes suffisantes pour moyenne, variances et covariance de (Y, X).
#[derive(Clone, Copy, Default)]
struct Moments {
    n: f64,
    y: f64,
    x: f64,
    yy: f64,
    xx: f64,
    xy: f64,
}

impl Moments {
    #[inline]
    fn push(&mut self, y: f64, x: f64) {
        self.n += 1.0;
        self.y += y;
        self.x += x;
        self.yy += y * y;
        self.xx += x * x;
        self.xy += x * y;
    }
    fn merge(a: Self, b: Self) -> Self {
        Self {
            n: a.n + b.n,
            y: a.y + b.y,
            x: a.x + b.x,
            yy: a.yy + b.yy,
            xx: a.xx + b.xx,
            xy: a.xy + b.xy,
        }
    }

    /// Estimateur à variable de contrôle de moyenne connue `ex`.
    fn finish(&self, ex: f64, control: bool, paths: usize) -> McResult {
        let n = self.n;
        let my = self.y / n;
        let mx = self.x / n;
        let vy = (self.yy / n - my * my) * n / (n - 1.0);
        let vx = (self.xx / n - mx * mx) * n / (n - 1.0);
        let cxy = (self.xy / n - mx * my) * n / (n - 1.0);
        let (beta, price, var) = if control && vx > 0.0 {
            let b = cxy / vx;
            (b, my - b * (mx - ex), (vy - cxy * cxy / vx).max(0.0))
        } else {
            (0.0, my, vy)
        };
        McResult {
            price,
            std_error: (var / n).sqrt(),
            paths,
            beta,
            variance_ratio: if var > 0.0 { vy / var } else { f64::INFINITY },
        }
    }
}

/// Lance `pairs` paires antithétiques ; `sample(rng)` rend (Y, X) déjà moyennés sur la paire.
fn simulate<F>(pairs: usize, seed: u64, sample: F) -> Moments
where
    F: Fn(&mut Xoshiro256pp) -> (f64, f64) + Sync,
{
    let blocks = pairs.div_ceil(BLOCK);
    (0..blocks)
        .into_par_iter()
        .map(|b| {
            let mut rng = Xoshiro256pp::stream(seed, b as u64);
            let count = BLOCK.min(pairs - b * BLOCK);
            let mut mo = Moments::default();
            for _ in 0..count {
                let (y, x) = sample(&mut rng);
                mo.push(y, x);
            }
            mo
        })
        // collect puis fold séquentiel : ordre de sommation fixe -> reproductible
        .collect::<Vec<_>>()
        .into_iter()
        .fold(Moments::default(), Moments::merge)
}

/// Option européenne.
pub fn european(kind: OptionKind, m: &Market, strike: f64, expiry: f64, cfg: McConfig) -> McResult {
    let pairs = cfg.paths.div_ceil(2).max(2);
    let drift = (m.rate - m.div_yield - 0.5 * m.vol * m.vol) * expiry;
    let sd = m.vol * expiry.sqrt();
    let disc = (-m.rate * expiry).exp();
    let mo = simulate(pairs, cfg.seed, |rng| {
        let z = rng.normal();
        let s1 = m.spot * (drift + sd * z).exp();
        let s2 = m.spot * (drift - sd * z).exp();
        let y = 0.5 * disc * (kind.payoff(s1, strike) + kind.payoff(s2, strike));
        let x = 0.5 * disc * (s1 + s2);
        (y, x)
    });
    mo.finish(
        m.spot * (-m.div_yield * expiry).exp(),
        cfg.control_variate,
        2 * pairs,
    )
}

/// Prix fermé de l'asiatique GÉOMÉTRIQUE à moyenne discrète sur `fixings` dates
/// équiréparties t_i = iT/n (i = 1..n). ln G est gaussien :
/// moyenne ln S + ν T (n+1)/(2n), variance σ² T (n+1)(2n+1)/(6n²), ν = r - q - σ²/2.
pub fn geometric_asian(
    kind: OptionKind,
    m: &Market,
    strike: f64,
    expiry: f64,
    fixings: usize,
) -> f64 {
    let n = fixings as f64;
    let nu = m.rate - m.div_yield - 0.5 * m.vol * m.vol;
    let mu = m.spot.ln() + nu * expiry * (n + 1.0) / (2.0 * n);
    let sg = m.vol * (expiry * (n + 1.0) * (2.0 * n + 1.0) / (6.0 * n * n)).sqrt();
    let disc = (-m.rate * expiry).exp();
    let fwd = (mu + 0.5 * sg * sg).exp();
    let d2 = (mu - strike.ln()) / sg;
    let d1 = d2 + sg;
    match kind {
        OptionKind::Call => disc * (fwd * norm_cdf(d1) - strike * norm_cdf(d2)),
        OptionKind::Put => disc * (strike * norm_cdf(-d2) - fwd * norm_cdf(-d1)),
    }
}

/// Asiatique ARITHMÉTIQUE à moyenne discrète (pas de formule fermée) :
/// payoff sur (1/n)·Σ S_{t_i}, contrôle par l'asiatique géométrique.
pub fn arithmetic_asian(
    kind: OptionKind,
    m: &Market,
    strike: f64,
    expiry: f64,
    fixings: usize,
    cfg: McConfig,
) -> McResult {
    assert!(fixings >= 1);
    let pairs = cfg.paths.div_ceil(2).max(2);
    let dt = expiry / fixings as f64;
    let drift = (m.rate - m.div_yield - 0.5 * m.vol * m.vol) * dt;
    let sd = m.vol * dt.sqrt();
    let disc = (-m.rate * expiry).exp();
    let inv_n = 1.0 / fixings as f64;
    let ln_s = m.spot.ln();
    let mo = simulate(pairs, cfg.seed, |rng| {
        let (mut l1, mut l2) = (ln_s, ln_s);
        let (mut a1, mut a2, mut g1, mut g2) = (0.0, 0.0, 0.0, 0.0);
        for _ in 0..fixings {
            let z = rng.normal();
            l1 += drift + sd * z;
            l2 += drift - sd * z;
            a1 += l1.exp();
            a2 += l2.exp();
            g1 += l1;
            g2 += l2;
        }
        let y = 0.5 * disc * (kind.payoff(a1 * inv_n, strike) + kind.payoff(a2 * inv_n, strike));
        let x = 0.5
            * disc
            * (kind.payoff((g1 * inv_n).exp(), strike) + kind.payoff((g2 * inv_n).exp(), strike));
        (y, x)
    });
    mo.finish(
        geometric_asian(kind, m, strike, expiry, fixings),
        cfg.control_variate,
        2 * pairs,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bs;

    fn mkt() -> Market {
        Market {
            spot: 100.0,
            rate: 0.05,
            div_yield: 0.01,
            vol: 0.2,
        }
    }

    #[test]
    fn europeenne_dans_l_ic_de_black_scholes() {
        for kind in [OptionKind::Call, OptionKind::Put] {
            for k in [80.0, 100.0, 120.0] {
                let exact = bs::price(kind, &mkt(), k, 1.0);
                let r = european(
                    kind,
                    &mkt(),
                    k,
                    1.0,
                    McConfig {
                        paths: 400_000,
                        seed: 1,
                        control_variate: true,
                    },
                );
                assert!(
                    (r.price - exact).abs() < 4.0 * r.std_error,
                    "{kind:?} K={k}: {} ± {} vs {exact}",
                    r.price,
                    r.std_error
                );
            }
        }
    }

    #[test]
    fn reproductible_quel_que_soit_le_parallelisme() {
        let cfg = McConfig {
            paths: 200_000,
            seed: 9,
            control_variate: true,
        };
        let a = european(OptionKind::Call, &mkt(), 100.0, 1.0, cfg);
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(1)
            .build()
            .unwrap();
        let b = pool.install(|| european(OptionKind::Call, &mkt(), 100.0, 1.0, cfg));
        assert_eq!(a.price.to_bits(), b.price.to_bits());
    }

    #[test]
    fn geometrique_a_une_fixation_egale_black_scholes() {
        // n = 1 : la moyenne géométrique est S_T -> européenne.
        let g = geometric_asian(OptionKind::Call, &mkt(), 100.0, 1.0, 1);
        assert!((g - bs::price(OptionKind::Call, &mkt(), 100.0, 1.0)).abs() < 1e-12);
    }

    #[test]
    fn asiatique_arithmetique_domine_la_geometrique() {
        // Inégalité arithmético-géométrique : A ≥ G chemin par chemin, donc le call
        // arithmétique vaut plus. Et les deux payoffs sont si corrélés que β ≈ 1.
        let cfg = McConfig {
            paths: 200_000,
            seed: 3,
            control_variate: true,
        };
        let r = arithmetic_asian(OptionKind::Call, &mkt(), 100.0, 1.0, 12, cfg);
        let g = geometric_asian(OptionKind::Call, &mkt(), 100.0, 1.0, 12);
        assert!(
            r.price > g,
            "AM-GM : arithmétique {} > géométrique {g}",
            r.price
        );
        assert!((r.beta - 1.0).abs() < 0.1, "β = {}", r.beta);
    }

    #[test]
    fn variable_de_controle_asiatique_reduit_fortement_la_variance() {
        let cfg = McConfig {
            paths: 100_000,
            seed: 5,
            control_variate: true,
        };
        let r = arithmetic_asian(OptionKind::Call, &mkt(), 100.0, 1.0, 52, cfg);
        assert!(r.variance_ratio > 50.0, "gain {}", r.variance_ratio);
        let sans = arithmetic_asian(
            OptionKind::Call,
            &mkt(),
            100.0,
            1.0,
            52,
            McConfig {
                control_variate: false,
                ..cfg
            },
        );
        assert!((r.price - sans.price).abs() < 4.0 * sans.std_error);
    }
}
