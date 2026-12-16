//! Arbre binomial de Cox-Ross-Rubinstein, européen et américain.
//!
//! u = e^{σ√Δt}, d = 1/u, probabilité risque-neutre p = (e^{(r-q)Δt} - d)/(u - d).
//! Récurrence arrière sur un seul vecteur (mémoire O(n), temps O(n²)). En
//! américain, chaque nœud prend le max entre continuation et exercice immédiat.
//!
//! Le prix CRR oscille autour de la limite selon la parité de n ; `price_smoothed`
//! moyenne n et n+1, ce qui divise l'erreur d'un ordre de grandeur pour le même coût.

use serde::Serialize;

use crate::model::{Exercise, Market, Vanilla};

/// Prix et grecques lus sur les premiers nœuds de l'arbre.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct TreeResult {
    pub price: f64,
    /// (V(1,1) - V(1,0)) / (S·u - S·d).
    pub delta: f64,
    /// Différence seconde sur les trois nœuds du pas 2.
    pub gamma: f64,
    /// (V(2,1) - V(0,0)) / (2Δt) : le nœud central du pas 2 a le même spot. Par an.
    pub theta: f64,
}

/// Prix par un arbre CRR à `steps` pas.
pub fn price(opt: &Vanilla, m: &Market, steps: usize) -> f64 {
    price_greeks(opt, m, steps).price
}

/// Prix et grecques par un arbre CRR à `steps` pas (au moins 2 pour les grecques).
pub fn price_greeks(opt: &Vanilla, m: &Market, steps: usize) -> TreeResult {
    assert!(steps >= 1, "au moins un pas");
    let n = steps;
    let dt = opt.expiry / n as f64;
    let u = (m.vol * dt.sqrt()).exp();
    let d = 1.0 / u;
    let growth = ((m.rate - m.div_yield) * dt).exp();
    let p = (growth - d) / (u - d);
    assert!(
        (0.0..=1.0).contains(&p),
        "probabilité risque-neutre hors de [0,1] (p={p}) : augmenter le nombre de pas"
    );
    let disc = (-m.rate * dt).exp();
    let (pu, pd) = (disc * p, disc * (1.0 - p));
    let u2 = u * u;

    // Valeurs à maturité : S·u^j·d^(n-j) = S·d^n·u^(2j)
    let mut s = m.spot * d.powi(n as i32);
    let mut v: Vec<f64> = (0..=n)
        .map(|_| {
            let x = opt.payoff(s);
            s *= u2;
            x
        })
        .collect();

    let american = opt.exercise == Exercise::American;
    let (mut lvl1, mut lvl2) = ([f64::NAN; 2], [f64::NAN; 3]);
    if n == 2 {
        lvl2.copy_from_slice(&v[..3]);
    }
    if n == 1 {
        lvl1.copy_from_slice(&v[..2]);
    }
    for i in (0..n).rev() {
        let mut s = m.spot * d.powi(i as i32);
        for j in 0..=i {
            let cont = pu * v[j + 1] + pd * v[j];
            v[j] = if american {
                cont.max(opt.payoff(s))
            } else {
                cont
            };
            s *= u2;
        }
        match i {
            2 => lvl2.copy_from_slice(&v[..3]),
            1 => lvl1.copy_from_slice(&v[..2]),
            _ => {}
        }
    }
    let sp = m.spot;
    let (su, sd, su2, sd2) = (sp * u, sp * d, sp * u2, sp * d * d);
    let delta = (lvl1[1] - lvl1[0]) / (su - sd);
    let gamma =
        ((lvl2[2] - lvl2[1]) / (su2 - sp) - (lvl2[1] - lvl2[0]) / (sp - sd2)) / (0.5 * (su2 - sd2));
    TreeResult {
        price: v[0],
        delta,
        gamma,
        theta: (lvl2[1] - v[0]) / (2.0 * dt),
    }
}

/// Moyenne des arbres à n et n+1 pas : amortit l'oscillation pair/impair de CRR.
/// Les deux arbres sont indépendants : ils sont calculés en parallèle.
pub fn price_smoothed(opt: &Vanilla, m: &Market, steps: usize) -> f64 {
    greeks_smoothed(opt, m, steps).price
}

/// Prix et grecques lissés (n et n+1 pas, en parallèle).
pub fn greeks_smoothed(opt: &Vanilla, m: &Market, steps: usize) -> TreeResult {
    let (a, b) = rayon::join(
        || price_greeks(opt, m, steps),
        || price_greeks(opt, m, steps + 1),
    );
    TreeResult {
        price: 0.5 * (a.price + b.price),
        delta: 0.5 * (a.delta + b.delta),
        gamma: 0.5 * (a.gamma + b.gamma),
        theta: 0.5 * (a.theta + b.theta),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{bs, OptionKind};

    #[test]
    fn converge_vers_black_scholes() {
        let m = Market {
            spot: 100.0,
            rate: 0.05,
            div_yield: 0.02,
            vol: 0.2,
        };
        for kind in [OptionKind::Call, OptionKind::Put] {
            let opt = Vanilla::european(kind, 100.0, 1.0);
            let exact = bs::price(kind, &m, 100.0, 1.0);
            let e = (price_smoothed(&opt, &m, 2000) - exact).abs();
            assert!(e < 2e-4, "{kind:?} erreur {e}");
        }
    }

    #[test]
    fn put_americain_exemple_hull() {
        // Hull, exemple 21.1 : S=50, K=50, r=10 %, σ=40 %, T=5 mois.
        // Arbre à 5 pas : 4.49 ; valeur convergée ≈ 4.28 (Hull : 4.283 avec 500 pas).
        let m = Market {
            spot: 50.0,
            rate: 0.10,
            div_yield: 0.0,
            vol: 0.40,
        };
        let opt = Vanilla::american(OptionKind::Put, 50.0, 5.0 / 12.0);
        assert!((price(&opt, &m, 5) - 4.49).abs() < 5e-3);
        assert!((price_smoothed(&opt, &m, 2000) - 4.28).abs() < 5e-3);
    }

    #[test]
    fn grecques_de_l_arbre_contre_black_scholes() {
        let m = Market {
            spot: 100.0,
            rate: 0.05,
            div_yield: 0.01,
            vol: 0.25,
        };
        for kind in [OptionKind::Call, OptionKind::Put] {
            let r = greeks_smoothed(&Vanilla::european(kind, 105.0, 1.0), &m, 2000);
            let g = bs::greeks(kind, &m, 105.0, 1.0);
            assert!(
                (r.delta - g.delta).abs() < 1e-3,
                "{kind:?} delta {} vs {}",
                r.delta,
                g.delta
            );
            assert!(
                (r.gamma - g.gamma).abs() < 1e-3,
                "{kind:?} gamma {} vs {}",
                r.gamma,
                g.gamma
            );
            assert!(
                (r.theta - g.theta).abs() < 5e-2,
                "{kind:?} theta {} vs {}",
                r.theta,
                g.theta
            );
        }
    }

    #[test]
    fn call_americain_sans_dividende_egal_europeen() {
        // Sans dividende, exercer un call avant l'échéance n'est jamais optimal (Merton).
        let m = Market {
            spot: 100.0,
            rate: 0.05,
            div_yield: 0.0,
            vol: 0.3,
        };
        let am = price(&Vanilla::american(OptionKind::Call, 95.0, 1.0), &m, 500);
        let eu = price(&Vanilla::european(OptionKind::Call, 95.0, 1.0), &m, 500);
        assert!((am - eu).abs() < 1e-10);
    }

    #[test]
    fn put_americain_vaut_plus_que_l_europeen() {
        let m = Market {
            spot: 100.0,
            rate: 0.08,
            div_yield: 0.0,
            vol: 0.25,
        };
        let am = price(&Vanilla::american(OptionKind::Put, 110.0, 1.0), &m, 500);
        let eu = price(&Vanilla::european(OptionKind::Put, 110.0, 1.0), &m, 500);
        assert!(am > eu + 0.1);
        assert!(am >= 10.0); // jamais sous la valeur d'exercice immédiat
    }
}
