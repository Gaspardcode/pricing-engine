//! Loi normale : densité et fonction de répartition, sans dépendance externe.

// Constantes de Cody recopiées telles que publiées : on ne les arrondit pas.
#![allow(clippy::excessive_precision)]

const INV_SQRT_2PI: f64 = 0.398_942_280_401_432_7;

/// Densité de la loi normale centrée réduite.
#[inline]
pub fn norm_pdf(x: f64) -> f64 {
    INV_SQRT_2PI * (-0.5 * x * x).exp()
}

/// Fonction de répartition de la loi normale centrée réduite.
///
/// Calculée par `erfc` (approximation de W. J. Cody, 1969, erreur relative
/// < 1e-15), ce qui garde une bonne précision RELATIVE dans les queues :
/// indispensable pour les options très hors de la monnaie.
pub fn norm_cdf(x: f64) -> f64 {
    0.5 * erfc(-x / std::f64::consts::SQRT_2)
}

/// Fonction d'erreur complémentaire, approximations rationnelles de Cody.
pub fn erfc(x: f64) -> f64 {
    let ax = x.abs();
    let r = if ax < 0.5 {
        // erfc = 1 - erf, erf par une rationnelle en x²
        const A: [f64; 5] = [
            3.161_123_743_870_565_6,
            1.138_641_541_510_501_6e2,
            3.774_852_376_853_020_2e2,
            3.209_377_589_138_469_5e3,
            1.857_777_061_846_031_5e-1,
        ];
        const B: [f64; 4] = [
            2.360_129_095_234_412_1e1,
            2.440_246_379_344_441_7e2,
            1.282_616_526_077_372_3e3,
            2.844_236_833_439_170_6e3,
        ];
        let z = x * x;
        let mut num = A[4] * z;
        let mut den = z;
        for i in 0..3 {
            num = (num + A[i]) * z;
            den = (den + B[i]) * z;
        }
        let erf = x * (num + A[3]) / (den + B[3]);
        return 1.0 - erf;
    } else if ax < 4.0 {
        const C: [f64; 9] = [
            5.641_884_969_886_700_9e-1,
            8.883_149_794_388_375_9,
            6.611_919_063_714_163e1,
            2.986_351_381_974_001_3e2,
            8.819_522_212_417_690_9e2,
            1.712_047_612_634_070_7e3,
            2.051_078_377_826_071_6e3,
            1.230_339_354_797_997_2e3,
            2.153_115_354_744_038_5e-8,
        ];
        const D: [f64; 8] = [
            1.574_492_611_070_983_5e1,
            1.176_939_508_913_125e2,
            5.371_811_018_620_098_6e2,
            1.621_389_574_566_690_2e3,
            3.290_799_235_733_459_7e3,
            4.362_619_090_143_247e3,
            3.439_367_674_143_721_6e3,
            1.230_339_354_803_749_5e3,
        ];
        let mut num = C[8] * ax;
        let mut den = ax;
        for i in 0..7 {
            num = (num + C[i]) * ax;
            den = (den + D[i]) * ax;
        }
        let r = (num + C[7]) / (den + D[7]);
        scale(ax, r)
    } else {
        const P: [f64; 6] = [
            3.053_266_349_612_323_4e-1,
            3.603_448_999_498_044_4e-1,
            1.257_817_261_112_292_6e-1,
            1.608_378_514_874_227_7e-2,
            6.587_491_615_298_378_5e-4,
            1.631_538_713_730_709_6e-2,
        ];
        const Q: [f64; 5] = [
            2.568_520_192_289_822_4,
            1.872_952_849_923_460_4,
            5.279_051_029_514_284_1e-1,
            6.051_834_131_244_131_9e-2,
            2.335_204_976_268_691_8e-3,
        ];
        const SQRPI: f64 = 5.641_895_835_477_562_9e-1; // 1/√π
        if ax > 26.6 {
            0.0
        } else {
            let z = 1.0 / (ax * ax);
            let mut num = P[5] * z;
            let mut den = z;
            for i in 0..4 {
                num = (num + P[i]) * z;
                den = (den + Q[i]) * z;
            }
            let r = z * (num + P[4]) / (den + Q[4]);
            let r = (SQRPI - r) / ax;
            scale(ax, r)
        }
    };
    if x < 0.0 {
        2.0 - r
    } else {
        r
    }
}

/// exp(-x²)·r calculé en deux morceaux pour éviter la perte de précision de x².
#[inline]
fn scale(ax: f64, r: f64) -> f64 {
    let ysq = (ax * 16.0).trunc() / 16.0;
    let del = (ax - ysq) * (ax + ysq);
    (-ysq * ysq).exp() * (-del).exp() * r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valeurs_de_reference() {
        // Valeurs tabulées de Φ (Abramowitz & Stegun, table 26.1)
        let cas = [
            (0.0, 0.5),
            (1.0, 0.841_344_746_068_542_9),
            (-1.0, 0.158_655_253_931_457_05),
            (1.96, 0.975_002_104_851_780_0),
            (3.0, 0.998_650_101_968_369_9),
            (-5.0, 2.866_515_718_791_939e-7),
        ];
        for (x, v) in cas {
            let rel = ((norm_cdf(x) - v) / v).abs();
            assert!(
                rel < 1e-14,
                "Φ({x}) = {} au lieu de {v} (rel {rel:e})",
                norm_cdf(x)
            );
        }
    }

    #[test]
    fn queue_lointaine_precision_relative() {
        // Φ(-10) = 7.619853024160527e-24 : une formule 1 - Φ(10) donnerait 0.
        let v = 7.619_853_024_160_527e-24;
        assert!(((norm_cdf(-10.0) - v) / v).abs() < 1e-12);
    }

    #[test]
    fn symetrie() {
        for i in -40..=40 {
            let x = i as f64 / 5.0;
            assert!((norm_cdf(x) + norm_cdf(-x) - 1.0).abs() < 1e-15);
        }
    }
}
