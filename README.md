# pricing-engine

Moteur de pricing d'options en Rust : quatre méthodes indépendantes qui se valident les
unes les autres, une CLI, et des tests contre des valeurs de référence publiées.

| Méthode | Produits | Points techniques |
|---|---|---|
| **Black-Scholes-Merton** (fermé) | européennes, 5 grecques, vol implicite | `erfc` de Cody (précision relative dans les queues), Newton protégé par bissection |
| **Arbre binomial CRR** | européennes, **américaines** | O(n) mémoire, lissage n / n+1 contre l'oscillation pair/impair |
| **Monte Carlo** | européennes, **asiatiques arithmétiques** | antithétiques + variable de contrôle à β optimal, parallèle (rayon), **reproductible quel que soit le nombre de threads** |
| **EDP Crank-Nicolson** | européennes, **américaines** | log-prix, démarrage de Rannacher, PSOR pour l'exercice anticipé, grecques sur grille |

Aucune dépendance sur la partie numérique : loi normale, générateur (xoshiro256++) et
solveurs sont écrits à la main. Seules dépendances : `rayon` (parallélisme) et `clap` (CLI).

## Utilisation

```bash
cargo build --release

# Put américain (Hull, exemple 21.1) : arbre + EDP, prime d'exercice anticipé
./target/release/pricer price --kind put --spot 50 --strike 50 --expiry 0.41667 \
    --rate 0.1 --vol 0.4 --american

# Européenne : les quatre méthodes côte à côte
./target/release/pricer price --kind call --spot 42 --strike 40 --expiry 0.5 --rate 0.1 --vol 0.2

# Volatilité implicite
./target/release/pricer iv --kind call --spot 42 --strike 40 --expiry 0.5 --rate 0.1 --price 4.7594

# Asiatique arithmétique, 52 fixations hebdomadaires
./target/release/pricer asian --kind call --spot 100 --strike 100 --expiry 1 --rate 0.05 \
    --vol 0.2 --fixings 52
```

Sortie de la deuxième commande :

```
méthode                            prix      delta      gamma         ms
Black-Scholes (fermé)          4.759422    0.77913   0.049963      0.014
arbre CRR (2000 pas)           4.759512                            2.395
EDP Crank-Nicolson             4.759308    0.77913   0.049966      2.326
Monte Carlo                    4.759734                           34.963
    ± 0.000404 (1 écart-type), 1000000 chemins, gain de variance du contrôle ×36.6
```

## Validation

`cargo test --release` : 22 tests, dont :

- **valeurs publiées** : Hull ex. 15.6 (call 4.7594, put 0.8086) ; Hull ex. 21.1 (put
  américain : 4.49 à 5 pas, ≈ 4.28 convergé) ; Φ tabulée (Abramowitz & Stegun) à 1e-14 près,
  Φ(-10) = 7.62e-24 en précision relative ;
- **identités** : parité call-put avec dividende (1e-12) ; call américain sans dividende =
  européen (Merton) ; put américain ≥ européen ; asiatique géométrique à 1 fixation = BS ;
  inégalité arithmético-géométrique ;
- **grecques analytiques contre différences finies** (delta, gamma, vega, thêta, rho) ;
- **vol implicite aller-retour** de 5 % à 200 % de vol, du très hors au très dans la monnaie,
  et refus des prix hors des bornes de non-arbitrage ;
- **méthodes croisées** : arbre → BS, EDP → BS (prix et grecques), EDP américaine → arbre,
  Monte Carlo dans 4 écarts-types de BS, **ordre 2 de Crank-Nicolson** vérifié ;
- **reproductibilité** : Monte Carlo bit à bit identique sur 1 thread et sur N threads.

## Performance et convergence

`cargo run --release --example bench` (laptop i7-6500U 4 threads, machine chargée par une VM :
chiffres pessimistes) :

| Opération | Temps |
|---|---|
| BS prix + 5 grecques | 154 ns (6.5 M options/s) |
| Vol implicite | 382 ns |
| Arbre CRR 1000 pas | 0.32 ms |
| EDP CN 400×400 européenne / américaine | 2.4 ms / 41 ms |
| Monte Carlo européen 10 M chemins | 263 ms (38 M chemins/s) |

Erreur absolue contre Black-Scholes, call ATM :

| n | CRR brut | CRR lissé | EDP CN (n×n) |
|---|---|---|---|
| 100 | 1.9e-2 | 5.6e-4 | 9.3e-3 |
| 200 | 9.7e-3 | 2.6e-4 | 2.3e-3 |
| 400 | 4.9e-3 | 1.3e-4 | 5.8e-4 |
| 800 | 2.4e-3 | 6.2e-5 | 1.5e-4 |

CRR converge en O(1/n), l'EDP en O(h²) (erreur ÷4 quand la grille double). Sur l'asiatique
arithmétique (52 fixations, 1 M chemins), la variable de contrôle géométrique fait passer
l'écart-type de 5.6e-3 à 2.1e-4 : **variance divisée par ~600**, soit 600× moins de chemins
pour la même précision.

## Choix de conception

- **Loi normale** : `0.5·erfc(-x/√2)` plutôt que `1 - Φ(-x)`, qui perd toute précision
  relative dans les queues (options très hors de la monnaie, vol implicite).
- **Vol implicite** : Newton converge en 3-4 itérations près de la solution mais diverge quand
  le vega s'annule ; l'encadrement [lo, hi] mis à jour à chaque pas garantit la convergence.
- **Monte Carlo reproductible** : un flux xoshiro256++ par bloc de 16 384 paires, dérivé de
  (graine, n° de bloc), et une réduction dans un ordre fixe. Indispensable pour déboguer ou
  auditer un prix : même graine, même résultat, quel que soit le matériel.
- **Rannacher** : sans lui, Crank-Nicolson propage le point anguleux du payoff en oscillations
  du gamma près du strike.

## Pistes

- Surface de volatilité implicite à partir de cotations réelles (calibration SVI).
- Brennan-Schwartz à la place de PSOR pour l'américain (solveur direct, ~10× plus rapide).
- Quasi-Monte Carlo (Sobol + pont brownien) pour l'asiatique ; grecques par pathwise / LRM.
- Heston (Monte Carlo QE d'Andersen, transformée de Fourier) pour le smile.
