//! Moteur de pricing d'options vanilles et asiatiques.
//!
//! Quatre méthodes indépendantes, qui se valident les unes les autres :
//!
//! | Méthode | Module | Produits | Rôle |
//! |---|---|---|---|
//! | Formule fermée Black-Scholes-Merton | [`bs`] | européennes, grecques, vol implicite | référence exacte |
//! | Arbre binomial CRR | [`tree`] | européennes, **américaines** | exercice anticipé |
//! | Monte Carlo (antithétique + variable de contrôle) | [`mc`] | européennes, **asiatiques** | dépendance au chemin |
//! | EDP Crank-Nicolson (Rannacher, PSOR) | [`pde`] | européennes, **américaines**, grecques sur grille | méthode numérique standard des desks |
//!
//! Autour des méthodes : un registre de moteurs interchangeables ([`engine`]) et
//! une couche service validée et bornée ([`service`]), partagée par l'API HTTP,
//! le serveur MCP et la CLI.
//!
//! Convention : temps en années, taux et volatilité annualisés, composition continue,
//! dividende sous forme de rendement continu `q`.

pub mod bs;
pub mod engine;
pub mod math;
pub mod mc;
pub mod model;
pub mod pde;
pub mod rng;
pub mod service;
pub mod spec;
pub mod tree;

pub use engine::{Engine, Instrument, Params, PricingError, Quote, Registry};
pub use model::{Asian, Exercise, Market, OptionKind, Vanilla};
pub use service::Service;
