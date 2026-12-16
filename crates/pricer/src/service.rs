//! Couche service : opérations de haut niveau, validées et bornées.
//!
//! C'est la seule porte d'entrée des façades (API HTTP, serveur MCP, CLI) : elles
//! désérialisent une requête, appellent [`Service`], sérialisent la réponse. La
//! validation et les plafonds sont donc écrits UNE fois. Les plafonds empêchent
//! une requête de monopoliser la machine (ex. 10⁹ chemins Monte Carlo).

use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::bs;
use crate::engine::{Instrument, Params, PricingError, Quote, Registry};
use crate::model::{Market, OptionKind};

/// Plafonds de taille des calculs.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct Limits {
    pub max_paths: usize,
    pub max_tree_steps: usize,
    pub max_pde_nodes: usize,
    pub max_fixings: usize,
    pub max_batch: usize,
    pub max_profile_points: usize,
    /// Plafond de chemins × points pour un profil Monte Carlo.
    pub max_profile_work: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_paths: 20_000_000,
            max_tree_steps: 20_000,
            max_pde_nodes: 4_000,
            max_fixings: 1_000,
            max_batch: 10_000,
            max_profile_points: 401,
            max_profile_work: 40_000_000,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PriceRequest {
    pub instrument: Instrument,
    pub market: Market,
    /// Moteur à utiliser ; absent = tous les moteurs compatibles, en parallèle.
    #[serde(default)]
    pub engine: Option<String>,
    #[serde(default)]
    pub params: Params,
}

#[derive(Clone, Debug, Serialize)]
pub struct PriceResponse {
    pub quotes: Vec<Quote>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct IvRequest {
    pub kind: OptionKind,
    pub strike: f64,
    pub expiry: f64,
    pub spot: f64,
    #[serde(default)]
    pub rate: f64,
    #[serde(default)]
    pub div_yield: f64,
    /// Prix observé de l'option européenne.
    pub price: f64,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct IvResponse {
    pub implied_vol: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProfileRequest {
    pub instrument: Instrument,
    pub market: Market,
    /// Moteur ; absent = "bs" si possible, sinon "pde".
    #[serde(default)]
    pub engine: Option<String>,
    pub spot_min: f64,
    pub spot_max: f64,
    #[serde(default = "default_points")]
    pub points: usize,
    #[serde(default)]
    pub params: Params,
}

fn default_points() -> usize {
    61
}

/// Prix et grecques en fonction du spot (une colonne par grandeur).
#[derive(Clone, Debug, Serialize)]
pub struct ProfileResponse {
    pub engine: String,
    pub spot: Vec<f64>,
    pub price: Vec<f64>,
    pub payoff: Vec<f64>,
    pub delta: Vec<Option<f64>>,
    pub gamma: Vec<Option<f64>>,
    pub elapsed_us: u64,
}

#[derive(Clone, Debug, Serialize)]
pub struct EngineInfo {
    pub id: &'static str,
    pub description: &'static str,
    /// Produits pris en charge, testés sur des exemples représentatifs.
    pub supports: Vec<&'static str>,
}

/// Résultat d'un élément de lot : la réponse ou le message d'erreur.
#[derive(Clone, Debug, Serialize)]
#[serde(untagged)]
pub enum BatchItem<T> {
    Ok(T),
    Err { error: String },
}

impl<T> From<Result<T, PricingError>> for BatchItem<T> {
    fn from(r: Result<T, PricingError>) -> Self {
        match r {
            Ok(x) => BatchItem::Ok(x),
            Err(e) => BatchItem::Err {
                error: e.to_string(),
            },
        }
    }
}

#[derive(Clone, Default)]
pub struct Service {
    pub registry: Registry,
    pub limits: Limits,
}

fn check(cond: bool, msg: impl Into<String>) -> Result<(), PricingError> {
    if cond {
        Ok(())
    } else {
        Err(PricingError::Invalid(msg.into()))
    }
}

fn finite_pos(x: f64, name: &str) -> Result<(), PricingError> {
    check(
        x.is_finite() && x > 0.0,
        format!("{name} doit être un réel > 0 (reçu {x})"),
    )
}

impl Service {
    pub fn new(registry: Registry, limits: Limits) -> Self {
        Self { registry, limits }
    }

    /// Vérifie un marché, un produit et des réglages.
    pub fn validate(&self, inst: &Instrument, m: &Market, p: &Params) -> Result<(), PricingError> {
        let l = &self.limits;
        finite_pos(m.spot, "spot")?;
        finite_pos(m.vol, "vol")?;
        check(m.vol <= 10.0, "vol doit être <= 10 (1000 %)")?;
        check(
            m.rate.is_finite() && m.rate.abs() <= 1.0,
            "rate doit être dans [-1, 1]",
        )?;
        check(
            m.div_yield.is_finite() && m.div_yield.abs() <= 1.0,
            "div_yield doit être dans [-1, 1]",
        )?;
        finite_pos(inst.strike(), "strike")?;
        finite_pos(inst.expiry(), "expiry")?;
        check(inst.expiry() <= 100.0, "expiry doit être <= 100 ans")?;
        if let Instrument::AsianArithmetic(a) = inst {
            check(
                (1..=l.max_fixings).contains(&a.fixings),
                format!("fixings dans [1, {}]", l.max_fixings),
            )?;
        }
        check(
            (2..=l.max_tree_steps).contains(&p.tree_steps),
            format!("tree_steps dans [2, {}]", l.max_tree_steps),
        )?;
        check(
            (2..=l.max_paths).contains(&p.mc_paths),
            format!("mc_paths dans [2, {}]", l.max_paths),
        )?;
        check(
            (4..=l.max_pde_nodes).contains(&p.pde_space)
                && (2..=l.max_pde_nodes).contains(&p.pde_time),
            format!("pde_space et pde_time dans [4, {}]", l.max_pde_nodes),
        )?;
        // CRR : probabilité risque-neutre dans [0,1] -> pas assez fin si |r-q|·√Δt > σ
        let dt = inst.expiry() / p.tree_steps as f64;
        check(
            (m.rate - m.div_yield).abs() * dt.sqrt() < m.vol,
            "tree_steps trop petit pour ces taux et cette vol (probabilité CRR hors de [0,1])",
        )?;
        Ok(())
    }

    /// Prix par un moteur, ou par tous les moteurs compatibles en parallèle.
    pub fn price(&self, req: &PriceRequest) -> Result<PriceResponse, PricingError> {
        self.validate(&req.instrument, &req.market, &req.params)?;
        let quotes = match &req.engine {
            Some(id) => vec![self
                .registry
                .quote(id, &req.instrument, &req.market, &req.params)?],
            None => self
                .registry
                .quote_all(&req.instrument, &req.market, &req.params),
        };
        Ok(PriceResponse { quotes })
    }

    /// Lot de requêtes indépendantes, réparties sur tous les cœurs.
    pub fn batch(
        &self,
        reqs: &[PriceRequest],
    ) -> Result<Vec<BatchItem<PriceResponse>>, PricingError> {
        check(
            reqs.len() <= self.limits.max_batch,
            format!("au plus {} requêtes par lot", self.limits.max_batch),
        )?;
        Ok(reqs.par_iter().map(|r| self.price(r).into()).collect())
    }

    pub fn implied_vol(&self, r: &IvRequest) -> Result<IvResponse, PricingError> {
        finite_pos(r.spot, "spot")?;
        finite_pos(r.strike, "strike")?;
        finite_pos(r.expiry, "expiry")?;
        finite_pos(r.price, "price")?;
        let m = Market {
            spot: r.spot,
            rate: r.rate,
            div_yield: r.div_yield,
            vol: 0.0,
        };
        bs::implied_vol(r.kind, &m, r.strike, r.expiry, r.price)
            .map(|implied_vol| IvResponse { implied_vol })
            .map_err(|e| PricingError::ImpliedVol(e.to_string()))
    }

    /// Vols implicites d'un lot de cotations (une surface, typiquement), en parallèle.
    pub fn implied_vol_batch(
        &self,
        rs: &[IvRequest],
    ) -> Result<Vec<BatchItem<IvResponse>>, PricingError> {
        check(
            rs.len() <= self.limits.max_batch,
            format!("au plus {} cotations par lot", self.limits.max_batch),
        )?;
        Ok(rs.par_iter().map(|r| self.implied_vol(r).into()).collect())
    }

    /// Prix, delta, gamma pour `points` spots équirépartis, calculés en parallèle.
    pub fn profile(&self, r: &ProfileRequest) -> Result<ProfileResponse, PricingError> {
        let l = &self.limits;
        self.validate(&r.instrument, &r.market, &r.params)?;
        finite_pos(r.spot_min, "spot_min")?;
        check(
            r.spot_max.is_finite() && r.spot_max > r.spot_min,
            "spot_max doit être > spot_min",
        )?;
        check(
            (2..=l.max_profile_points).contains(&r.points),
            format!("points dans [2, {}]", l.max_profile_points),
        )?;
        let id = match &r.engine {
            Some(id) => id.clone(),
            None if self
                .registry
                .get("bs")
                .is_some_and(|e| e.supports(&r.instrument)) =>
            {
                "bs".into()
            }
            None => "pde".into(),
        };
        if id == "mc" {
            check(
                r.points * r.params.mc_paths <= l.max_profile_work,
                format!("points × mc_paths doit rester <= {}", l.max_profile_work),
            )?;
        }
        let t0 = std::time::Instant::now();
        let spots: Vec<f64> = (0..r.points)
            .map(|i| r.spot_min + (r.spot_max - r.spot_min) * i as f64 / (r.points - 1) as f64)
            .collect();
        let quotes: Result<Vec<Quote>, PricingError> = spots
            .par_iter()
            .map(|&s| {
                let m = Market {
                    spot: s,
                    ..r.market
                };
                self.registry.quote(&id, &r.instrument, &m, &r.params)
            })
            .collect();
        let quotes = quotes?;
        Ok(ProfileResponse {
            engine: id,
            payoff: spots.iter().map(|&s| r.instrument.payoff(s)).collect(),
            price: quotes.iter().map(|q| q.valuation.price).collect(),
            delta: quotes.iter().map(|q| q.valuation.greeks.delta).collect(),
            gamma: quotes.iter().map(|q| q.valuation.greeks.gamma).collect(),
            spot: spots,
            elapsed_us: t0.elapsed().as_micros() as u64,
        })
    }

    /// Moteurs disponibles et produits pris en charge.
    pub fn engines(&self) -> Vec<EngineInfo> {
        use crate::model::{Asian, Vanilla};
        let samples: [(&str, Instrument); 3] = [
            (
                "vanilla_european",
                Instrument::Vanilla(Vanilla::european(OptionKind::Call, 1.0, 1.0)),
            ),
            (
                "vanilla_american",
                Instrument::Vanilla(Vanilla::american(OptionKind::Put, 1.0, 1.0)),
            ),
            (
                "asian_arithmetic",
                Instrument::AsianArithmetic(Asian {
                    kind: OptionKind::Call,
                    strike: 1.0,
                    expiry: 1.0,
                    fixings: 12,
                }),
            ),
        ];
        self.registry
            .engines()
            .map(|e| EngineInfo {
                id: e.id(),
                description: e.description(),
                supports: samples
                    .iter()
                    .filter(|(_, i)| e.supports(i))
                    .map(|(n, _)| *n)
                    .collect(),
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Vanilla;

    fn req(engine: Option<&str>) -> PriceRequest {
        PriceRequest {
            instrument: Instrument::Vanilla(Vanilla::european(OptionKind::Call, 100.0, 1.0)),
            market: Market {
                spot: 100.0,
                rate: 0.05,
                div_yield: 0.0,
                vol: 0.2,
            },
            engine: engine.map(String::from),
            params: Params::default(),
        }
    }

    #[test]
    fn requete_json_minimale() {
        let j = r#"{"instrument":{"type":"vanilla","kind":"call","strike":100,"expiry":1},
                    "market":{"spot":100,"vol":0.2}}"#;
        let r: PriceRequest = serde_json::from_str(j).unwrap();
        let resp = Service::default().price(&r).unwrap();
        assert_eq!(resp.quotes.len(), 4);
    }

    #[test]
    fn validation_et_plafonds() {
        let s = Service::default();
        let mut r = req(None);
        r.market.vol = -0.1;
        assert!(matches!(s.price(&r), Err(PricingError::Invalid(_))));
        let mut r = req(Some("mc"));
        r.params.mc_paths = 1_000_000_000;
        assert!(matches!(s.price(&r), Err(PricingError::Invalid(_))));
    }

    #[test]
    fn lot_parallele_garde_l_ordre_et_isole_les_erreurs() {
        let s = Service::default();
        let mut bad = req(Some("bs"));
        bad.market.spot = 0.0;
        let out = s.batch(&[req(Some("bs")), bad, req(Some("tree"))]).unwrap();
        assert!(matches!(&out[0], BatchItem::Ok(r) if r.quotes[0].engine == "bs"));
        assert!(matches!(&out[1], BatchItem::Err { .. }));
        assert!(matches!(&out[2], BatchItem::Ok(r) if r.quotes[0].engine == "tree"));
    }

    #[test]
    fn profil_delta_croissant_pour_un_call() {
        let r = ProfileRequest {
            instrument: req(None).instrument,
            market: req(None).market,
            engine: None,
            spot_min: 50.0,
            spot_max: 150.0,
            points: 21,
            params: Params::default(),
        };
        let p = Service::default().profile(&r).unwrap();
        assert_eq!(p.engine, "bs");
        let d: Vec<f64> = p.delta.iter().map(|x| x.unwrap()).collect();
        assert!(d.windows(2).all(|w| w[1] >= w[0]));
        assert!(p
            .price
            .iter()
            .zip(&p.payoff)
            .all(|(v, f)| v + 1e-12 >= f * (-0.05f64).exp()));
    }

    #[test]
    fn surface_de_vols_implicites() {
        let s = Service::default();
        let quotes: Vec<IvRequest> = [80.0, 100.0, 120.0]
            .iter()
            .map(|&k| IvRequest {
                kind: OptionKind::Call,
                strike: k,
                expiry: 1.0,
                spot: 100.0,
                rate: 0.01,
                div_yield: 0.0,
                price: bs::price(
                    OptionKind::Call,
                    &Market {
                        spot: 100.0,
                        rate: 0.01,
                        div_yield: 0.0,
                        vol: 0.3,
                    },
                    k,
                    1.0,
                ),
            })
            .collect();
        for item in s.implied_vol_batch(&quotes).unwrap() {
            let BatchItem::Ok(r) = item else { panic!() };
            assert!((r.implied_vol - 0.3).abs() < 1e-8);
        }
    }

    #[test]
    fn catalogue_des_moteurs() {
        let e = Service::default().engines();
        let mc = e.iter().find(|x| x.id == "mc").unwrap();
        assert_eq!(mc.supports, ["vanilla_european", "asian_arithmetic"]);
    }
}
