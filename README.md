# pricing-engine

Moteur de pricing d'options en Rust : quatre méthodes numériques indépendantes derrière une
interface commune, exposées par une **CLI**, une **API HTTP JSON** avec interface web, et un
**serveur MCP** pour que des agents IA s'en servent comme d'un outil.

![Interface web](docs/ui.png)

| Méthode | Produits | Points techniques |
|---|---|---|
| **Black-Scholes-Merton** | européennes, 5 grecques, vol implicite | `erfc` de Cody (précision relative dans les queues), Newton protégé par bissection |
| **Arbre binomial CRR** | européennes, **américaines** | lissage n / n+1 (deux arbres en parallèle), grecques lues sur l'arbre |
| **Monte Carlo** | européennes, **asiatiques arithmétiques** | antithétiques + variable de contrôle à β optimal, parallèle et **reproductible quel que soit le nombre de threads** |
| **EDP Crank-Nicolson** | européennes, **américaines** | log-prix, démarrage de Rannacher, **Brennan-Schwartz** (direct) ou PSOR pour l'exercice anticipé |

## Architecture

```
crates/
  pricer/       cœur : modèles, méthodes, registre de moteurs, couche service, spec OpenAPI
  pricer-cli/   binaire `pricer`
  pricer-api/   binaire `pricer-api` : API HTTP (axum) + interface web
  pricer-mcp/   binaire `pricer-mcp` : serveur MCP sur stdio
```

- **Registre de moteurs** (`engine.rs`) : chaque méthode implémente le trait `Engine`
  (`id`, `supports(instrument)`, `value`). Le registre route vers un moteur nommé ou vers
  **tous les moteurs compatibles, en parallèle**, pour recouper un prix. Ajouter une méthode
  (Heston, Fourier...) = implémenter le trait : l'API, la CLI et les agents la voient aussitôt.
- **Couche service** (`service.rs`) : seule porte d'entrée des trois façades. Validation des
  entrées et **plafonds** (chemins, pas, taille des lots) écrits une seule fois.
- **Spécification OpenAPI** (`crates/pricer/spec/openapi.json`) : source unique des schémas.
  L'API la sert, le serveur MCP en dérive les `inputSchema` de ses outils.
- **Parallélisme** (rayon) : moteurs d'une comparaison, lots de prix et de vols implicites,
  points d'un profil, chemins Monte Carlo, arbres n et n+1. Côté HTTP, les calculs tournent hors
  du runtime async (`spawn_blocking`) sous un sémaphore, pour ne pas sur-souscrire les cœurs.

## Démarrage

```bash
cargo build --release

# Interface web + API sur http://127.0.0.1:8080
./target/release/pricer-api            # PRICER_ADDR=0.0.0.0:8080 pour écouter ailleurs

# CLI
./target/release/pricer price --kind put --spot 50 --strike 50 --expiry 0.41667 \
    --rate 0.1 --vol 0.4 --american
./target/release/pricer iv --kind call --spot 42 --strike 40 --expiry 0.5 --rate 0.1 --price 4.7594
./target/release/pricer asian --kind call --spot 100 --strike 100 --expiry 1 --rate 0.05 \
    --vol 0.2 --fixings 52
echo '{"instrument":{"type":"vanilla","kind":"call","strike":100,"expiry":1},
       "market":{"spot":100,"vol":0.2}}' | ./target/release/pricer json
```

## API HTTP

| Route | Rôle |
|---|---|
| `GET /` | interface web |
| `GET /v1/openapi.json` | spécification OpenAPI 3.1 |
| `GET /v1/engines` | moteurs, produits pris en charge, plafonds |
| `POST /v1/price` | prix + grecques, un moteur (`engine`) ou tous en parallèle |
| `POST /v1/batch` | jusqu'à 10 000 requêtes, réparties sur les cœurs, erreurs isolées |
| `POST /v1/implied-vol` | vol implicite d'une cotation |
| `POST /v1/implied-vol/batch` | surface de vols implicites |
| `POST /v1/profile` | prix, payoff, delta, gamma sur une plage de spots |

```bash
curl -s localhost:8080/v1/price -H 'content-type: application/json' -d '{
  "instrument": {"type": "vanilla", "kind": "put", "exercise": "american", "strike": 50, "expiry": 0.41667},
  "market": {"spot": 50, "rate": 0.1, "vol": 0.4}
}'
# {"quotes":[{"engine":"tree","price":4.2845,"greeks":{"delta":-0.4140,...},"elapsed_us":1780},
#            {"engine":"pde", "price":4.2837,"greeks":{"delta":-0.4140,...},"elapsed_us":3622}]}
```

Erreurs : `400` paramètre invalide, `404` moteur inconnu, `422` produit non pris en charge par
le moteur ou prix hors des bornes de non-arbitrage ; corps `{"error", "detail", "message"}`.

## Serveur MCP (agents)

`pricer-mcp` expose le moteur en outils [MCP](https://modelcontextprotocol.io) :
`list_engines`, `price_option`, `batch_price`, `implied_vol`, `implied_vol_surface`,
`greeks_profile`. Tous en lecture seule et idempotents, avec schémas d'entrée typés et
erreurs rendues à l'agent plutôt qu'en erreur de protocole.

```bash
claude mcp add pricer -- "$PWD/target/release/pricer-mcp"   # Claude Code
```

Le dépôt contient aussi un `.mcp.json` : ouvert dans Claude Code, le serveur est proposé
automatiquement. Un agent peut alors répondre à « quel est le prix de ce put américain, et
les méthodes sont-elles d'accord ? » en appelant `price_option`, sans recopier de formule.

## Validation

`cargo test --release --workspace` : 43 tests, dont :

- **valeurs publiées** : Hull ex. 15.6 (call 4.7594, put 0.8086) ; Hull ex. 21.1 (put
  américain : 4.49 à 5 pas, ≈ 4.28 convergé) ; Φ tabulée à 1e-14 près, Φ(-10) en précision relative ;
- **identités** : parité call-put avec dividende (1e-12) ; call américain sans dividende =
  européen ; asiatique géométrique à 1 fixation = Black-Scholes ; inégalité arithmético-géométrique ;
- **grecques** analytiques contre différences finies ; grecques de l'arbre et de l'EDP contre BS ;
- **méthodes croisées** : arbre, EDP et Monte Carlo contre BS ; EDP américaine contre arbre ;
  Brennan-Schwartz = PSOR à 1e-7 ; ordre 2 de Crank-Nicolson vérifié ;
- **reproductibilité** : Monte Carlo identique bit à bit sur 1 et sur N threads ;
- **façades** : codes HTTP, lots, schémas MCP auto-suffisants, poignée de main MCP.

## Performance

`cargo run --release -p pricer --example bench` (i7-6500U, 4 threads) :

| Opération | Temps |
|---|---|
| BS prix + 5 grecques | 110 ns (9 M options/s) |
| Vol implicite | 354 ns |
| Arbre CRR 1000 pas | 0.27 ms |
| EDP CN 400×400 européenne / américaine (Brennan-Schwartz) | 2.3 ms / 3.6 ms |
| Monte Carlo européen 10 M chemins | 154 ms (65 M chemins/s) |

Brennan-Schwartz rend l'américaine en EDP **~12× plus rapide** que PSOR (3.6 ms contre 41 ms)
pour le même prix. Erreur contre Black-Scholes (call ATM) : CRR brut en O(1/n), CRR lissé ~30×
plus précis, EDP en O(h²) (5.8e-4 à 400×400). Asiatique arithmétique : la variable de contrôle
géométrique divise la variance par ~600.

## Choix de conception

- **Loi normale** : `0.5·erfc(-x/√2)` plutôt que `1 - Φ(-x)`, qui perd la précision relative dans
  les queues (options très hors de la monnaie, vol implicite).
- **Vol implicite** : Newton converge en 3-4 itérations mais diverge quand le vega s'annule ;
  l'encadrement mis à jour à chaque pas garantit la convergence.
- **Monte Carlo reproductible** : un flux xoshiro256++ par bloc de 16 384 paires, dérivé de
  (graine, n° de bloc), réduit dans un ordre fixe. Même graine, même prix, sur toute machine.
- **Rannacher** : sans lui, Crank-Nicolson propage le point anguleux du payoff en oscillations
  du gamma près du strike.
- **Plafonds dans la couche service** : une API de calcul publique doit refuser 10⁹ chemins
  plutôt que de saturer la machine.

## Pistes

- Surface de volatilité calibrée (SVI) à partir de cotations réelles ; Heston (Monte Carlo QE,
  Fourier) comme moteurs supplémentaires du registre.
- Quasi-Monte Carlo (Sobol + pont brownien) ; grecques Monte Carlo pathwise / LRM.
- Mesures Prometheus sur l'API (latence par moteur).

Licence MIT.
