//! Arbre binomial de Cox-Ross-Rubinstein, européen et américain.
//!
//! u = e^{σ√Δt}, d = 1/u, probabilité risque-neutre p = (e^{(r-q)Δt} - d)/(u - d).
//! Récurrence arrière sur un seul vecteur (mémoire O(n), temps O(n²)). En
//! américain, chaque nœud prend le max entre continuation et exercice immédiat.
//!
//! Le prix CRR oscille autour de la limite selon la parité de n ; `price_smoothed`
//! moyenne n et n+1, ce qui divise l'erreur d'un ordre de grandeur pour le même coût.

use crate::model::{Exercise, Market, Vanilla};

/// Prix par un arbre CRR à `steps` pas.
pub fn price(opt: &Vanilla, m: &Market, steps: usize) -> f64 {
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
    }
    v[0]
}

/// Moyenne des arbres à n et n+1 pas : amortit l'oscillation pair/impair de CRR.
pub fn price_smoothed(opt: &Vanilla, m: &Market, steps: usize) -> f64 {
    0.5 * (price(opt, m, steps) + price(opt, m, steps + 1))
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
