//! Registre de moteurs : une interface commune devant les méthodes numériques.
//!
//! Chaque moteur implémente [`Engine`] : il déclare les produits qu'il sait
//! pricer ([`Engine::supports`]) et rend une [`Valuation`]. Le [`Registry`]
//! route une demande vers un moteur nommé, ou vers TOUS les moteurs compatibles
//! en parallèle pour les comparer. Ajouter une méthode = implémenter le trait et
//! l'enregistrer : l'API HTTP, la CLI et le serveur MCP la voient aussitôt.

use std::sync::Arc;
use std::time::Instant;

use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::model::{Asian, Exercise, Market, Vanilla};
use crate::{bs, mc, pde, tree};

/// Produit à pricer.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Instrument {
    Vanilla(Vanilla),
    AsianArithmetic(Asian),
}

impl Instrument {
    pub fn expiry(&self) -> f64 {
        match self {
            Instrument::Vanilla(v) => v.expiry,
            Instrument::AsianArithmetic(a) => a.expiry,
        }
    }

    pub fn strike(&self) -> f64 {
        match self {
            Instrument::Vanilla(v) => v.strike,
            Instrument::AsianArithmetic(a) => a.strike,
        }
    }

    /// Payoff à maturité pour un spot donné (pour l'asiatique : moyenne = spot).
    pub fn payoff(&self, spot: f64) -> f64 {
        match self {
            Instrument::Vanilla(v) => v.payoff(spot),
            Instrument::AsianArithmetic(a) => a.kind.payoff(spot, a.strike),
        }
    }
}

/// Réglages numériques communs (chaque moteur lit ceux qui le concernent).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Params {
    pub tree_steps: usize,
    pub mc_paths: usize,
    pub seed: u64,
    pub pde_space: usize,
    pub pde_time: usize,
}

impl Default for Params {
    fn default() -> Self {
        Self {
            tree_steps: 1000,
            mc_paths: 200_000,
            seed: 42,
            pde_space: 400,
            pde_time: 400,
        }
    }
}

/// Grecques disponibles (chaque méthode n'en calcule pas toujours toutes).
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
pub struct PartialGreeks {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delta: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gamma: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vega: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub theta: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rho: Option<f64>,
}

/// Résultat brut d'un moteur.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Valuation {
    pub price: f64,
    /// Erreur standard (méthodes stochastiques seulement).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub std_error: Option<f64>,
    pub greeks: PartialGreeks,
}

/// Valorisation horodatée renvoyée par le registre.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Quote {
    pub engine: &'static str,
    #[serde(flatten)]
    pub valuation: Valuation,
    pub elapsed_us: u64,
}

/// Erreurs de pricing, toutes affichables à un utilisateur ou un agent.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "error", content = "detail", rename_all = "snake_case")]
pub enum PricingError {
    UnknownEngine(String),
    Unsupported { engine: String, instrument: String },
    Invalid(String),
    ImpliedVol(String),
}

impl std::fmt::Display for PricingError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PricingError::UnknownEngine(e) => write!(f, "moteur inconnu : {e}"),
            PricingError::Unsupported { engine, instrument } => {
                write!(f, "le moteur {engine} ne sait pas pricer {instrument}")
            }
            PricingError::Invalid(m) => write!(f, "paramètre invalide : {m}"),
            PricingError::ImpliedVol(m) => write!(f, "{m}"),
        }
    }
}

impl std::error::Error for PricingError {}

/// Interface commune d'une méthode de pricing.
pub trait Engine: Send + Sync {
    /// Identifiant court et stable (utilisé dans l'API).
    fn id(&self) -> &'static str;
    fn description(&self) -> &'static str;
    fn supports(&self, inst: &Instrument) -> bool;
    fn value(&self, inst: &Instrument, m: &Market, p: &Params) -> Valuation;
}

pub struct BlackScholes;
pub struct Binomial;
pub struct MonteCarlo;
pub struct FiniteDifference;

fn european(inst: &Instrument) -> Option<&Vanilla> {
    match inst {
        Instrument::Vanilla(v) if v.exercise == Exercise::European => Some(v),
        _ => None,
    }
}

impl Engine for BlackScholes {
    fn id(&self) -> &'static str {
        "bs"
    }
    fn description(&self) -> &'static str {
        "Formule fermée de Black-Scholes-Merton : prix exact et 5 grecques analytiques"
    }
    fn supports(&self, inst: &Instrument) -> bool {
        european(inst).is_some()
    }
    fn value(&self, inst: &Instrument, m: &Market, _: &Params) -> Valuation {
        let v = european(inst).expect("supports() vérifié par le registre");
        let g = bs::greeks(v.kind, m, v.strike, v.expiry);
        Valuation {
            price: g.price,
            std_error: None,
            greeks: PartialGreeks {
                delta: Some(g.delta),
                gamma: Some(g.gamma),
                vega: Some(g.vega),
                theta: Some(g.theta),
                rho: Some(g.rho),
            },
        }
    }
}

impl Engine for Binomial {
    fn id(&self) -> &'static str {
        "tree"
    }
    fn description(&self) -> &'static str {
        "Arbre binomial CRR lissé (n et n+1 pas en parallèle) : européennes et américaines"
    }
    fn supports(&self, inst: &Instrument) -> bool {
        matches!(inst, Instrument::Vanilla(_))
    }
    fn value(&self, inst: &Instrument, m: &Market, p: &Params) -> Valuation {
        let Instrument::Vanilla(v) = inst else {
            unreachable!()
        };
        let r = tree::greeks_smoothed(v, m, p.tree_steps.max(2));
        Valuation {
            price: r.price,
            std_error: None,
            greeks: PartialGreeks {
                delta: Some(r.delta),
                gamma: Some(r.gamma),
                theta: Some(r.theta),
                ..Default::default()
            },
        }
    }
}

impl Engine for MonteCarlo {
    fn id(&self) -> &'static str {
        "mc"
    }
    fn description(&self) -> &'static str {
        "Monte Carlo parallèle et reproductible (antithétiques + variable de contrôle) : européennes, asiatiques"
    }
    fn supports(&self, inst: &Instrument) -> bool {
        european(inst).is_some() || matches!(inst, Instrument::AsianArithmetic(_))
    }
    fn value(&self, inst: &Instrument, m: &Market, p: &Params) -> Valuation {
        let cfg = mc::McConfig {
            paths: p.mc_paths,
            seed: p.seed,
            control_variate: true,
        };
        let r = match inst {
            Instrument::Vanilla(v) => mc::european(v.kind, m, v.strike, v.expiry, cfg),
            Instrument::AsianArithmetic(a) => {
                mc::arithmetic_asian(a.kind, m, a.strike, a.expiry, a.fixings, cfg)
            }
        };
        Valuation {
            price: r.price,
            std_error: Some(r.std_error),
            greeks: PartialGreeks::default(),
        }
    }
}

impl Engine for FiniteDifference {
    fn id(&self) -> &'static str {
        "pde"
    }
    fn description(&self) -> &'static str {
        "EDP Crank-Nicolson (Rannacher, Brennan-Schwartz) : européennes et américaines, grecques sur grille"
    }
    fn supports(&self, inst: &Instrument) -> bool {
        matches!(inst, Instrument::Vanilla(_))
    }
    fn value(&self, inst: &Instrument, m: &Market, p: &Params) -> Valuation {
        let Instrument::Vanilla(v) = inst else {
            unreachable!()
        };
        let r = pde::price(v, m, pde::Grid::new(p.pde_space, p.pde_time));
        Valuation {
            price: r.price,
            std_error: None,
            greeks: PartialGreeks {
                delta: Some(r.delta),
                gamma: Some(r.gamma),
                theta: Some(r.theta),
                ..Default::default()
            },
        }
    }
}

/// Ensemble des moteurs disponibles.
#[derive(Clone)]
pub struct Registry {
    engines: Vec<Arc<dyn Engine>>,
}

impl Default for Registry {
    /// Les quatre moteurs du crate.
    fn default() -> Self {
        let mut r = Self::empty();
        r.register(BlackScholes);
        r.register(Binomial);
        r.register(MonteCarlo);
        r.register(FiniteDifference);
        r
    }
}

impl Registry {
    pub fn empty() -> Self {
        Self {
            engines: Vec::new(),
        }
    }

    /// Ajoute un moteur (remplace celui de même identifiant).
    pub fn register(&mut self, e: impl Engine + 'static) {
        self.engines.retain(|x| x.id() != e.id());
        self.engines.push(Arc::new(e));
    }

    pub fn engines(&self) -> impl Iterator<Item = &dyn Engine> {
        self.engines.iter().map(|e| e.as_ref())
    }

    pub fn get(&self, id: &str) -> Option<&dyn Engine> {
        self.engines().find(|e| e.id() == id)
    }

    /// Valorise avec le moteur `id`.
    pub fn quote(
        &self,
        id: &str,
        inst: &Instrument,
        m: &Market,
        p: &Params,
    ) -> Result<Quote, PricingError> {
        let e = self
            .get(id)
            .ok_or_else(|| PricingError::UnknownEngine(id.to_string()))?;
        if !e.supports(inst) {
            return Err(PricingError::Unsupported {
                engine: id.to_string(),
                instrument: describe(inst),
            });
        }
        Ok(timed(e, inst, m, p))
    }

    /// Valorise avec TOUS les moteurs compatibles, en parallèle (ordre d'enregistrement).
    pub fn quote_all(&self, inst: &Instrument, m: &Market, p: &Params) -> Vec<Quote> {
        self.engines
            .par_iter()
            .filter(|e| e.supports(inst))
            .map(|e| timed(e.as_ref(), inst, m, p))
            .collect()
    }
}

fn timed(e: &dyn Engine, inst: &Instrument, m: &Market, p: &Params) -> Quote {
    let t0 = Instant::now();
    let valuation = e.value(inst, m, p);
    Quote {
        engine: e.id(),
        valuation,
        elapsed_us: t0.elapsed().as_micros() as u64,
    }
}

/// Description lisible d'un produit, pour les messages d'erreur.
pub fn describe(inst: &Instrument) -> String {
    match inst {
        Instrument::Vanilla(v) => format!(
            "{:?} {:?} K={} T={}",
            v.exercise, v.kind, v.strike, v.expiry
        ),
        Instrument::AsianArithmetic(a) => {
            format!(
                "asiatique {:?} K={} T={} ({} fixations)",
                a.kind, a.strike, a.expiry, a.fixings
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::OptionKind;

    fn mkt() -> Market {
        Market {
            spot: 100.0,
            rate: 0.05,
            div_yield: 0.0,
            vol: 0.2,
        }
    }

    #[test]
    fn tous_les_moteurs_s_accordent_sur_une_europeenne() {
        let inst = Instrument::Vanilla(Vanilla::european(OptionKind::Call, 100.0, 1.0));
        let q = Registry::default().quote_all(&inst, &mkt(), &Params::default());
        assert_eq!(
            q.iter().map(|x| x.engine).collect::<Vec<_>>(),
            ["bs", "tree", "mc", "pde"]
        );
        let exact = q[0].valuation.price;
        for x in &q {
            let tol = x.valuation.std_error.map_or(2e-3, |se| 4.0 * se);
            assert!(
                (x.valuation.price - exact).abs() < tol,
                "{} : {}",
                x.engine,
                x.valuation.price
            );
        }
    }

    #[test]
    fn routage_selon_le_produit() {
        let r = Registry::default();
        let am = Instrument::Vanilla(Vanilla::american(OptionKind::Put, 100.0, 1.0));
        let ids: Vec<_> = r
            .quote_all(&am, &mkt(), &Params::default())
            .iter()
            .map(|q| q.engine)
            .collect();
        assert_eq!(ids, ["tree", "pde"]);
        assert!(matches!(
            r.quote("bs", &am, &mkt(), &Params::default()),
            Err(PricingError::Unsupported { .. })
        ));
        assert!(matches!(
            r.quote("heston", &am, &mkt(), &Params::default()),
            Err(PricingError::UnknownEngine(_))
        ));
    }

    #[test]
    fn json_aller_retour() {
        let j = r#"{"type":"vanilla","kind":"put","exercise":"american","strike":95,"expiry":0.5}"#;
        let inst: Instrument = serde_json::from_str(j).unwrap();
        assert_eq!(
            inst,
            Instrument::Vanilla(Vanilla::american(OptionKind::Put, 95.0, 0.5))
        );
        let a = r#"{"type":"asian_arithmetic","kind":"call","strike":100,"expiry":1,"fixings":12}"#;
        assert!(matches!(
            serde_json::from_str::<Instrument>(a).unwrap(),
            Instrument::AsianArithmetic(_)
        ));
    }

    #[test]
    fn un_moteur_tiers_s_enregistre() {
        struct Intrinseque;
        impl Engine for Intrinseque {
            fn id(&self) -> &'static str {
                "intrinsic"
            }
            fn description(&self) -> &'static str {
                "valeur intrinsèque"
            }
            fn supports(&self, _: &Instrument) -> bool {
                true
            }
            fn value(&self, inst: &Instrument, m: &Market, _: &Params) -> Valuation {
                Valuation {
                    price: inst.payoff(m.spot),
                    std_error: None,
                    greeks: PartialGreeks::default(),
                }
            }
        }
        let mut r = Registry::default();
        r.register(Intrinseque);
        let inst = Instrument::Vanilla(Vanilla::european(OptionKind::Call, 90.0, 1.0));
        assert_eq!(
            r.quote("intrinsic", &inst, &mkt(), &Params::default())
                .unwrap()
                .valuation
                .price,
            10.0
        );
    }
}
