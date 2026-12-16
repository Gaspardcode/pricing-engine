//! `pricer` : interface en ligne de commande du moteur.
//!
//!     pricer price --kind put --spot 50 --strike 50 --expiry 0.4167 --rate 0.1 --vol 0.4 --american
//!     pricer iv --kind call --spot 100 --strike 105 --expiry 0.5 --rate 0.03 --price 4.2
//!     pricer asian --kind call --spot 100 --strike 100 --expiry 1 --rate 0.05 --vol 0.2 --fixings 52

use std::time::Instant;

use clap::{Args, Parser, Subcommand, ValueEnum};
use pricer::service::PriceRequest;
use pricer::{bs, mc, pde, tree, Market, OptionKind, Vanilla};

#[derive(Parser)]
#[command(
    name = "pricer",
    version,
    about = "Moteur de pricing d'options (BS, arbre, Monte Carlo, EDP)"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Requête JSON sur stdin (objet = un prix, tableau = un lot), réponse JSON sur stdout.
    /// Même format que POST /v1/price et /v1/batch de l'API.
    Json,
    /// Prix et grecques d'une vanille par toutes les méthodes applicables.
    Price {
        #[command(flatten)]
        c: Common,
        #[arg(long)]
        vol: f64,
        /// Exercice américain (sinon européen).
        #[arg(long)]
        american: bool,
        #[arg(long, default_value_t = 2000)]
        steps: usize,
        #[arg(long, default_value_t = 1_000_000)]
        paths: usize,
    },
    /// Volatilité implicite d'une européenne à partir de son prix.
    Iv {
        #[command(flatten)]
        c: Common,
        #[arg(long)]
        price: f64,
    },
    /// Asiatique arithmétique à moyenne discrète (Monte Carlo + contrôle géométrique).
    Asian {
        #[command(flatten)]
        c: Common,
        #[arg(long)]
        vol: f64,
        #[arg(long, default_value_t = 12)]
        fixings: usize,
        #[arg(long, default_value_t = 1_000_000)]
        paths: usize,
    },
}

#[derive(Args)]
struct Common {
    #[arg(long, value_enum)]
    kind: Kind,
    #[arg(long)]
    spot: f64,
    #[arg(long)]
    strike: f64,
    /// Maturité en années.
    #[arg(long)]
    expiry: f64,
    #[arg(long, default_value_t = 0.0)]
    rate: f64,
    /// Rendement du dividende continu.
    #[arg(long, default_value_t = 0.0)]
    div: f64,
    #[arg(long, default_value_t = 42)]
    seed: u64,
}

#[derive(Clone, Copy, ValueEnum)]
enum Kind {
    Call,
    Put,
}

impl From<Kind> for OptionKind {
    fn from(k: Kind) -> Self {
        match k {
            Kind::Call => OptionKind::Call,
            Kind::Put => OptionKind::Put,
        }
    }
}

fn market(c: &Common, vol: f64) -> Market {
    Market {
        spot: c.spot,
        rate: c.rate,
        div_yield: c.div,
        vol,
    }
}

fn timed<T>(f: impl FnOnce() -> T) -> (T, f64) {
    let t0 = Instant::now();
    let x = f();
    (x, t0.elapsed().as_secs_f64() * 1e3)
}

fn main() {
    match Cli::parse().cmd {
        Cmd::Json => {
            let mut input = String::new();
            std::io::Read::read_to_string(&mut std::io::stdin(), &mut input)
                .expect("lecture de stdin");
            let svc = pricer::Service::default();
            let out = match serde_json::from_str::<serde_json::Value>(&input) {
                Ok(v) if v.is_array() => serde_json::from_value::<Vec<PriceRequest>>(v)
                    .map_err(|e| e.to_string())
                    .and_then(|r| {
                        svc.batch(&r)
                            .map(|x| serde_json::json!(x))
                            .map_err(|e| e.to_string())
                    }),
                Ok(v) => serde_json::from_value::<PriceRequest>(v)
                    .map_err(|e| e.to_string())
                    .and_then(|r| {
                        svc.price(&r)
                            .map(|x| serde_json::json!(x))
                            .map_err(|e| e.to_string())
                    }),
                Err(e) => Err(format!("JSON invalide : {e}")),
            };
            match out {
                Ok(v) => println!("{}", serde_json::to_string_pretty(&v).unwrap()),
                Err(e) => {
                    eprintln!("erreur : {e}");
                    std::process::exit(1);
                }
            }
        }
        Cmd::Price {
            c,
            vol,
            american,
            steps,
            paths,
        } => {
            let m = market(&c, vol);
            let kind: OptionKind = c.kind.into();
            let opt = if american {
                Vanilla::american(kind, c.strike, c.expiry)
            } else {
                Vanilla::european(kind, c.strike, c.expiry)
            };
            println!(
                "{:<26} {:>12} {:>10} {:>10} {:>10}",
                "méthode", "prix", "delta", "gamma", "ms"
            );
            if !american {
                let (g, ms) = timed(|| bs::greeks(kind, &m, c.strike, c.expiry));
                println!(
                    "{:<26} {:>12.6} {:>10.5} {:>10.6} {:>10.3}",
                    "Black-Scholes (fermé)", g.price, g.delta, g.gamma, ms
                );
                println!(
                    "    vega {:.5}  theta/an {:.5}  rho {:.5}",
                    g.vega, g.theta, g.rho
                );
            }
            let (p, ms) = timed(|| tree::price_smoothed(&opt, &m, steps));
            println!(
                "{:<26} {:>12.6} {:>10} {:>10} {:>10.3}",
                format!("arbre CRR ({steps} pas)"),
                p,
                "",
                "",
                ms
            );
            let (r, ms) = timed(|| pde::price(&opt, &m, pde::Grid::default()));
            println!(
                "{:<26} {:>12.6} {:>10.5} {:>10.6} {:>10.3}",
                "EDP Crank-Nicolson", r.price, r.delta, r.gamma, ms
            );
            if !american {
                let cfg = mc::McConfig {
                    paths,
                    seed: c.seed,
                    control_variate: true,
                };
                let (r, ms) = timed(|| mc::european(kind, &m, c.strike, c.expiry, cfg));
                println!(
                    "{:<26} {:>12.6} {:>10} {:>10} {:>10.3}",
                    "Monte Carlo", r.price, "", "", ms
                );
                println!(
                    "    ± {:.6} (1 écart-type), {} chemins, gain de variance du contrôle ×{:.1}",
                    r.std_error, r.paths, r.variance_ratio
                );
            } else {
                let eu = bs::price(kind, &m, c.strike, c.expiry);
                println!(
                    "    européenne équivalente {eu:.6} -> prime d'exercice anticipé {:.6}",
                    p - eu
                );
            }
        }
        Cmd::Iv { c, price } => {
            let m = market(&c, 0.0);
            match bs::implied_vol(c.kind.into(), &m, c.strike, c.expiry, price) {
                Ok(v) => println!("volatilité implicite : {:.6} ({:.4} %)", v, 100.0 * v),
                Err(e) => {
                    eprintln!("erreur : {e:?}");
                    std::process::exit(1);
                }
            }
        }
        Cmd::Asian {
            c,
            vol,
            fixings,
            paths,
        } => {
            let m = market(&c, vol);
            let kind: OptionKind = c.kind.into();
            let geo = mc::geometric_asian(kind, &m, c.strike, c.expiry, fixings);
            let cfg = mc::McConfig {
                paths,
                seed: c.seed,
                control_variate: true,
            };
            let (r, ms) =
                timed(|| mc::arithmetic_asian(kind, &m, c.strike, c.expiry, fixings, cfg));
            let (lo, hi) = r.ci95();
            println!("asiatique arithmétique ({fixings} fixations) : {:.6}  IC95 [{lo:.6}, {hi:.6}]  ({ms:.1} ms)", r.price);
            println!("asiatique géométrique (fermé)            : {geo:.6}");
            println!(
                "gain de variance du contrôle géométrique : ×{:.0}  (β = {:.4})",
                r.variance_ratio, r.beta
            );
        }
    }
}
