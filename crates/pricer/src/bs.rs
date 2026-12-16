//! Black-Scholes-Merton : prix fermés, grecques analytiques, volatilité implicite.

use crate::math::{norm_cdf, norm_pdf};
use serde::Serialize;

use crate::model::{Market, OptionKind};

/// Sensibilités du prix. Thêta par AN (diviser par 365 pour un thêta journalier),
/// vega et rho pour une variation de 1 (soit 100 points de vol / de taux).
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Greeks {
    pub price: f64,
    pub delta: f64,
    pub gamma: f64,
    pub vega: f64,
    pub theta: f64,
    pub rho: f64,
}

/// Prix d'une option européenne.
pub fn price(kind: OptionKind, m: &Market, strike: f64, expiry: f64) -> f64 {
    greeks(kind, m, strike, expiry).price
}

/// Prix et grecques d'une option européenne.
///
/// Cas dégénérés traités explicitement : maturité nulle (valeur intrinsèque) et
/// volatilité nulle (valeur actualisée du payoff sur le forward).
pub fn greeks(kind: OptionKind, m: &Market, strike: f64, expiry: f64) -> Greeks {
    let (s, k, t, r, q, v) = (m.spot, strike, expiry, m.rate, m.div_yield, m.vol);
    let sign = match kind {
        OptionKind::Call => 1.0,
        OptionKind::Put => -1.0,
    };
    if t <= 0.0 {
        let itm = sign * (s - k) > 0.0;
        return Greeks {
            price: kind.payoff(s, k),
            delta: if itm { sign } else { 0.0 },
            gamma: 0.0,
            vega: 0.0,
            theta: 0.0,
            rho: 0.0,
        };
    }
    let dq = (-q * t).exp();
    let dr = (-r * t).exp();
    let sd = v * t.sqrt();
    if sd < 1e-12 {
        let fwd = sign * (s * dq - k * dr);
        let itm = fwd > 0.0;
        return Greeks {
            price: fwd.max(0.0),
            delta: if itm { sign * dq } else { 0.0 },
            gamma: 0.0,
            vega: 0.0,
            theta: if itm {
                sign * (q * s * dq - r * k * dr)
            } else {
                0.0
            },
            rho: if itm { sign * k * t * dr } else { 0.0 },
        };
    }
    let d1 = ((s / k).ln() + (r - q + 0.5 * v * v) * t) / sd;
    let d2 = d1 - sd;
    let nd1 = norm_cdf(sign * d1);
    let nd2 = norm_cdf(sign * d2);
    let pdf1 = norm_pdf(d1);
    Greeks {
        price: sign * (s * dq * nd1 - k * dr * nd2),
        delta: sign * dq * nd1,
        gamma: dq * pdf1 / (s * sd),
        vega: s * dq * pdf1 * t.sqrt(),
        theta: -s * dq * pdf1 * v / (2.0 * t.sqrt()) + sign * (q * s * dq * nd1 - r * k * dr * nd2),
        rho: sign * k * t * dr * nd2,
    }
}

/// Erreur de la volatilité implicite.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub enum IvError {
    /// Prix hors des bornes de non-arbitrage : aucune volatilité ne le reproduit.
    OutOfBounds { lower: f64, upper: f64 },
    /// Pas de convergence dans le nombre d'itérations alloué (ne devrait pas arriver).
    NoConvergence,
}

impl std::fmt::Display for IvError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            IvError::OutOfBounds { lower, upper } => write!(
                f,
                "prix hors des bornes de non-arbitrage ]{lower:.6}, {upper:.6}[ : aucune volatilité ne le reproduit"
            ),
            IvError::NoConvergence => write!(f, "volatilité implicite : pas de convergence"),
        }
    }
}

impl std::error::Error for IvError {}

/// Volatilité implicite : la vol qui redonne `target` par Black-Scholes.
///
/// Newton-Raphson (dérivée = vega) protégé par un encadrement : si un pas de
/// Newton sort de l'intervalle courant ou si le vega s'annule (options très hors
/// de la monnaie), on prend le milieu (bissection). Converge donc toujours, et
/// quadratiquement près de la solution.
pub fn implied_vol(
    kind: OptionKind,
    m: &Market,
    strike: f64,
    expiry: f64,
    target: f64,
) -> Result<f64, IvError> {
    let dq = (-m.div_yield * expiry).exp();
    let dr = (-m.rate * expiry).exp();
    let (lower, upper) = match kind {
        OptionKind::Call => ((m.spot * dq - strike * dr).max(0.0), m.spot * dq),
        OptionKind::Put => ((strike * dr - m.spot * dq).max(0.0), strike * dr),
    };
    if !(target > lower && target < upper) {
        return Err(IvError::OutOfBounds { lower, upper });
    }
    let (mut lo, mut hi) = (1e-9, 10.0);
    // Point de départ de Brenner-Subrahmanyam, borné à l'intervalle.
    let mut sigma =
        ((2.0 * std::f64::consts::PI / expiry).sqrt() * target / m.spot).clamp(0.05, 3.0);
    for _ in 0..200 {
        let g = greeks(kind, &Market { vol: sigma, ..*m }, strike, expiry);
        let diff = g.price - target;
        if diff.abs() < 1e-12 * target.max(1e-8) {
            return Ok(sigma);
        }
        if diff > 0.0 {
            hi = sigma;
        } else {
            lo = sigma;
        }
        let newton = sigma - diff / g.vega;
        sigma = if g.vega > 1e-12 && newton > lo && newton < hi {
            newton
        } else {
            0.5 * (lo + hi)
        };
        if hi - lo < 1e-15 {
            return Ok(sigma);
        }
    }
    Err(IvError::NoConvergence)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hull() -> Market {
        Market {
            spot: 42.0,
            rate: 0.10,
            div_yield: 0.0,
            vol: 0.20,
        }
    }

    #[test]
    fn exemple_hull_15_6() {
        // Hull, Options, Futures and Other Derivatives : c = 4.76, p = 0.81
        let c = price(OptionKind::Call, &hull(), 40.0, 0.5);
        let p = price(OptionKind::Put, &hull(), 40.0, 0.5);
        assert!((c - 4.7594).abs() < 1e-4, "call {c}");
        assert!((p - 0.8086).abs() < 1e-4, "put {p}");
    }

    #[test]
    fn parite_call_put_avec_dividende() {
        let m = Market {
            spot: 100.0,
            rate: 0.03,
            div_yield: 0.02,
            vol: 0.3,
        };
        for k in [60.0, 90.0, 100.0, 110.0, 150.0] {
            let c = price(OptionKind::Call, &m, k, 2.0);
            let p = price(OptionKind::Put, &m, k, 2.0);
            let rhs = m.spot * (-0.02f64 * 2.0).exp() - k * (-0.03f64 * 2.0).exp();
            assert!((c - p - rhs).abs() < 1e-12, "K={k}");
        }
    }

    #[test]
    fn grecques_contre_differences_finies() {
        let m = Market {
            spot: 100.0,
            rate: 0.05,
            div_yield: 0.01,
            vol: 0.25,
        };
        let (k, t) = (105.0, 0.75);
        for kind in [OptionKind::Call, OptionKind::Put] {
            let g = greeks(kind, &m, k, t);
            let f = |mm: Market, tt: f64| price(kind, &mm, k, tt);
            let h = 1e-4;
            let up = |dx: f64| Market {
                spot: m.spot + dx,
                ..m
            };
            let delta = (f(up(h), t) - f(up(-h), t)) / (2.0 * h);
            let gamma = (f(up(h), t) - 2.0 * g.price + f(up(-h), t)) / (h * h);
            let vega = (f(
                Market {
                    vol: m.vol + h,
                    ..m
                },
                t,
            ) - f(
                Market {
                    vol: m.vol - h,
                    ..m
                },
                t,
            )) / (2.0 * h);
            let rho = (f(
                Market {
                    rate: m.rate + h,
                    ..m
                },
                t,
            ) - f(
                Market {
                    rate: m.rate - h,
                    ..m
                },
                t,
            )) / (2.0 * h);
            let theta = -(f(m, t + h) - f(m, t - h)) / (2.0 * h);
            assert!((g.delta - delta).abs() < 1e-7, "{kind:?} delta");
            assert!((g.gamma - gamma).abs() < 1e-4, "{kind:?} gamma");
            assert!((g.vega - vega).abs() < 1e-6, "{kind:?} vega");
            assert!((g.rho - rho).abs() < 1e-6, "{kind:?} rho");
            assert!(
                (g.theta - theta).abs() < 1e-6,
                "{kind:?} theta {} vs {}",
                g.theta,
                theta
            );
        }
    }

    #[test]
    fn vol_implicite_aller_retour() {
        let m = Market {
            spot: 100.0,
            rate: 0.02,
            div_yield: 0.0,
            vol: 0.0,
        };
        for &vol in &[0.05, 0.2, 0.8, 2.0] {
            for &k in &[50.0, 80.0, 100.0, 130.0, 200.0] {
                for kind in [OptionKind::Call, OptionKind::Put] {
                    let px = price(kind, &Market { vol, ..m }, k, 1.0);
                    let intrinsic_fwd = match kind {
                        OptionKind::Call => (m.spot - k * (-m.rate).exp()).max(0.0),
                        OptionKind::Put => (k * (-m.rate).exp() - m.spot).max(0.0),
                    };
                    if px - intrinsic_fwd < 1e-8 {
                        continue; // valeur temps nulle en double précision : vol non identifiable
                    }
                    let iv = implied_vol(kind, &m, k, 1.0, px).unwrap();
                    assert!((iv - vol).abs() < 1e-7, "{kind:?} K={k} vol={vol} -> {iv}");
                }
            }
        }
    }

    #[test]
    fn vol_implicite_refuse_un_prix_d_arbitrage() {
        let m = hull();
        assert!(matches!(
            implied_vol(OptionKind::Call, &m, 40.0, 0.5, 50.0),
            Err(IvError::OutOfBounds { .. })
        ));
    }
}
