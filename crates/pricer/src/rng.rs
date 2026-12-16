//! Générateur pseudo-aléatoire xoshiro256++ et tirages gaussiens.
//!
//! Écrit à la main plutôt que tiré d'une crate pour deux raisons : contrôler
//! exactement l'ensemencement (un flux indépendant par bloc de chemins Monte
//! Carlo, donc un résultat identique quel que soit le nombre de threads), et
//! garder le moteur sans dépendance sur la partie numérique.

/// SplitMix64 : sert uniquement à dériver des graines bien mélangées.
#[inline]
pub fn splitmix64(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// xoshiro256++ (Blackman & Vigna, 2019) : période 2^256 - 1, rapide, de bonne qualité.
#[derive(Clone, Debug)]
pub struct Xoshiro256pp {
    s: [u64; 4],
    spare: Option<f64>,
}

impl Xoshiro256pp {
    pub fn seed_from(seed: u64) -> Self {
        let mut sm = seed;
        let s = [
            splitmix64(&mut sm),
            splitmix64(&mut sm),
            splitmix64(&mut sm),
            splitmix64(&mut sm),
        ];
        Self { s, spare: None }
    }

    /// Flux numéro `stream` dérivé de `seed` : flux distincts et reproductibles.
    pub fn stream(seed: u64, stream: u64) -> Self {
        let mut sm = seed ^ stream.wrapping_mul(0xD1B5_4A32_D192_ED03);
        Self::seed_from(splitmix64(&mut sm))
    }

    #[inline]
    pub fn next_u64(&mut self) -> u64 {
        let s = &mut self.s;
        let result = s[0].wrapping_add(s[3]).rotate_left(23).wrapping_add(s[0]);
        let t = s[1] << 17;
        s[2] ^= s[0];
        s[3] ^= s[1];
        s[1] ^= s[2];
        s[0] ^= s[3];
        s[2] ^= t;
        s[3] = s[3].rotate_left(45);
        result
    }

    /// Uniforme dans [0, 1), 53 bits de mantisse.
    #[inline]
    pub fn uniform(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 * (1.0 / (1u64 << 53) as f64)
    }

    /// Gaussienne centrée réduite, méthode polaire de Marsaglia (deux tirages par rejet).
    #[inline]
    pub fn normal(&mut self) -> f64 {
        if let Some(z) = self.spare.take() {
            return z;
        }
        loop {
            let u = 2.0 * self.uniform() - 1.0;
            let v = 2.0 * self.uniform() - 1.0;
            let s = u * u + v * v;
            if s > 0.0 && s < 1.0 {
                let m = (-2.0 * s.ln() / s).sqrt();
                self.spare = Some(v * m);
                return u * m;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moments_de_la_gaussienne() {
        let mut r = Xoshiro256pp::seed_from(42);
        let n = 1_000_000;
        let (mut s1, mut s2, mut s4) = (0.0, 0.0, 0.0);
        for _ in 0..n {
            let z = r.normal();
            s1 += z;
            s2 += z * z;
            s4 += z * z * z * z;
        }
        let n = n as f64;
        assert!((s1 / n).abs() < 5e-3, "moyenne {}", s1 / n);
        assert!((s2 / n - 1.0).abs() < 5e-3, "variance {}", s2 / n);
        assert!((s4 / n - 3.0).abs() < 3e-2, "kurtosis {}", s4 / n);
    }

    #[test]
    fn flux_reproductibles_et_distincts() {
        let a: Vec<u64> = (0..4)
            .map(|_| Xoshiro256pp::stream(7, 3).next_u64())
            .collect();
        assert!(a.windows(2).all(|w| w[0] == w[1]));
        assert_ne!(
            Xoshiro256pp::stream(7, 3).next_u64(),
            Xoshiro256pp::stream(7, 4).next_u64()
        );
    }
}
