//! Débit et convergence de chaque méthode.   cargo run --release --example bench
use std::hint::black_box;
use std::time::Instant;

use pricer::{bs, mc, pde, tree, Market, OptionKind, Vanilla};

fn per_call<T>(n: usize, mut f: impl FnMut(usize) -> T) -> f64 {
    let t0 = Instant::now();
    for i in 0..n {
        black_box(f(i));
    }
    t0.elapsed().as_secs_f64() / n as f64
}

fn main() {
    let m = Market {
        spot: 100.0,
        rate: 0.05,
        div_yield: 0.02,
        vol: 0.2,
    };
    let (k, t) = (100.0, 1.0);
    let exact = bs::price(OptionKind::Call, &m, k, t);
    let eu = Vanilla::european(OptionKind::Call, k, t);
    println!("Call ATM S=K=100, T=1, r=5 %, q=2 %, σ=20 % ; Black-Scholes = {exact:.10}\n");

    println!("== Débit ==");
    let ns = per_call(2_000_000, |i| {
        bs::greeks(OptionKind::Call, &m, k + (i % 64) as f64 * 0.1, t)
    }) * 1e9;
    println!(
        "BS prix + 5 grecques          {ns:>10.1} ns / option   ({:.1} M options/s)",
        1e3 / ns
    );
    let target = bs::price(OptionKind::Call, &m, 110.0, t);
    let ns = per_call(200_000, |_| {
        bs::implied_vol(OptionKind::Call, &m, 110.0, t, target)
    }) * 1e9;
    println!("vol implicite (Newton sûr)    {ns:>10.1} ns / résolution");
    let ms = per_call(20, |_| tree::price(&eu, &m, 1000)) * 1e3;
    println!("arbre CRR 1000 pas            {ms:>10.3} ms");
    let ms = per_call(20, |_| pde::price(&eu, &m, pde::Grid::default())) * 1e3;
    println!("EDP CN 400×400 (européen)     {ms:>10.3} ms");
    let am = Vanilla::american(OptionKind::Put, k, t);
    let ms = per_call(5, |_| pde::price(&am, &m, pde::Grid::default())) * 1e3;
    println!("EDP CN 400×400 (américain)    {ms:>10.3} ms");
    let cfg = mc::McConfig {
        paths: 10_000_000,
        seed: 1,
        control_variate: true,
    };
    let t0 = Instant::now();
    let r = mc::european(OptionKind::Call, &m, k, t, cfg);
    let s = t0.elapsed().as_secs_f64();
    println!(
        "Monte Carlo 10 M chemins      {:>10.1} ms   ({:.0} M chemins/s, {} threads)",
        s * 1e3,
        1e-6 * r.paths as f64 / s,
        rayon::current_num_threads()
    );

    println!("\n== Convergence vers Black-Scholes (erreur absolue) ==");
    println!("{:>8} {:>14} {:>14}", "pas", "CRR brut", "CRR lissé");
    for n in [50, 100, 200, 400, 800, 1600] {
        let raw = (tree::price(&eu, &m, n) - exact).abs();
        let smooth = (tree::price_smoothed(&eu, &m, n) - exact).abs();
        println!("{n:>8} {raw:>14.3e} {smooth:>14.3e}");
    }
    println!("{:>8} {:>14}", "grille", "EDP CN");
    for n in [50, 100, 200, 400, 800] {
        let e = (pde::price(&eu, &m, pde::Grid { space: n, time: n }).price - exact).abs();
        println!("{n:>8} {e:>14.3e}");
    }
    println!(
        "{:>8} {:>14} {:>14} {:>12}",
        "chemins", "erreur MC", "écart-type", "gain ctrl"
    );
    for p in [10_000, 100_000, 1_000_000] {
        let r = mc::european(
            OptionKind::Call,
            &m,
            k,
            t,
            mc::McConfig {
                paths: p,
                seed: 7,
                control_variate: true,
            },
        );
        println!(
            "{p:>8} {:>14.3e} {:>14.3e} {:>12.1}",
            (r.price - exact).abs(),
            r.std_error,
            r.variance_ratio
        );
    }

    println!("\n== Asiatique arithmétique, 52 fixations, 1 M chemins ==");
    for cv in [false, true] {
        let r = mc::arithmetic_asian(
            OptionKind::Call,
            &m,
            k,
            t,
            52,
            mc::McConfig {
                paths: 1_000_000,
                seed: 3,
                control_variate: cv,
            },
        );
        println!(
            "{:<22} prix {:.6}  écart-type {:.2e}",
            if cv {
                "avec contrôle géom."
            } else {
                "antithétique seul"
            },
            r.price,
            r.std_error
        );
    }
}
