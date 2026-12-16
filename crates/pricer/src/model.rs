//! Description des contrats et du marché (sérialisables en JSON).

use serde::{Deserialize, Serialize};

/// Call ou put.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OptionKind {
    Call,
    Put,
}

/// Exercice à l'échéance seulement, ou à tout instant.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Exercise {
    #[default]
    European,
    American,
}

/// Paramètres de marché, supposés constants (modèle de Black-Scholes).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Market {
    /// Prix du sous-jacent.
    pub spot: f64,
    /// Taux sans risque, composition continue.
    #[serde(default)]
    pub rate: f64,
    /// Rendement du dividende, continu.
    #[serde(default)]
    pub div_yield: f64,
    /// Volatilité annualisée.
    pub vol: f64,
}

/// Option vanille : call ou put, européenne ou américaine.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Vanilla {
    pub kind: OptionKind,
    #[serde(default)]
    pub exercise: Exercise,
    pub strike: f64,
    /// Maturité en années.
    pub expiry: f64,
}

/// Option asiatique à moyenne ARITHMÉTIQUE discrète, `fixings` dates équiréparties.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Asian {
    pub kind: OptionKind,
    pub strike: f64,
    pub expiry: f64,
    pub fixings: usize,
}

impl OptionKind {
    /// Valeur d'exercice immédiat.
    #[inline]
    pub fn payoff(self, spot: f64, strike: f64) -> f64 {
        match self {
            OptionKind::Call => (spot - strike).max(0.0),
            OptionKind::Put => (strike - spot).max(0.0),
        }
    }
}

impl Vanilla {
    pub fn european(kind: OptionKind, strike: f64, expiry: f64) -> Self {
        Self {
            kind,
            exercise: Exercise::European,
            strike,
            expiry,
        }
    }

    pub fn american(kind: OptionKind, strike: f64, expiry: f64) -> Self {
        Self {
            kind,
            exercise: Exercise::American,
            strike,
            expiry,
        }
    }

    #[inline]
    pub fn payoff(&self, spot: f64) -> f64 {
        self.kind.payoff(spot, self.strike)
    }
}
