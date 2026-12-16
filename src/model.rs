//! Description des contrats et du marché.

/// Call ou put.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OptionKind {
    Call,
    Put,
}

/// Exercice à l'échéance seulement, ou à tout instant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Exercise {
    European,
    American,
}

/// Paramètres de marché, supposés constants (modèle de Black-Scholes).
#[derive(Clone, Copy, Debug)]
pub struct Market {
    /// Prix du sous-jacent.
    pub spot: f64,
    /// Taux sans risque, composition continue.
    pub rate: f64,
    /// Rendement du dividende, continu.
    pub div_yield: f64,
    /// Volatilité annualisée.
    pub vol: f64,
}

/// Option vanille : call ou put, européenne ou américaine.
#[derive(Clone, Copy, Debug)]
pub struct Vanilla {
    pub kind: OptionKind,
    pub exercise: Exercise,
    pub strike: f64,
    /// Maturité en années.
    pub expiry: f64,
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
