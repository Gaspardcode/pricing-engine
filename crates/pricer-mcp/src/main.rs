//! `pricer-mcp` : le moteur exposé en outils MCP (Model Context Protocol), sur stdio.
//!
//! Un agent (Claude Code, Claude Desktop, tout client MCP) peut alors pricer,
//! comparer les méthodes, calculer des vols implicites ou un profil de grecques
//! en appelant des outils typés, au lieu de recopier des formules.
//!
//!     claude mcp add pricer -- /chemin/vers/target/release/pricer-mcp
//!
//! Transport : JSON-RPC 2.0, un message par ligne sur stdin/stdout ; les journaux
//! vont sur stderr (stdout est réservé au protocole). Les schémas d'entrée des
//! outils sont tirés de la spécification OpenAPI du cœur (`pricer::spec`) : une
//! seule définition pour l'API HTTP et pour les agents.

use std::io::{BufRead, Write};

use pricer::service::{IvRequest, PriceRequest, ProfileRequest};
use pricer::{PricingError, Service};
use serde_json::{json, Value};

const PROTOCOL_VERSIONS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];

const INSTRUCTIONS: &str = "Moteur de pricing d'options (Black-Scholes, arbre binomial, Monte Carlo, EDP). \
Temps en années, taux/vol/dividende annualisés en décimal (20 % = 0.2), composition continue. \
Pour comparer les méthodes, appeler price_option sans 'engine'. Les américaines passent par 'tree' ou 'pde', \
les asiatiques par 'mc'. Toujours citer l'erreur standard d'un prix Monte Carlo.";

/// Définition d'un outil : nom, description, schéma d'entrée.
struct Tool {
    name: &'static str,
    title: &'static str,
    description: &'static str,
    schema: Value,
}

/// Schémas OpenAPI (`components.schemas`) réécrits en `$defs` JSON Schema.
fn defs() -> Value {
    let spec: Value = serde_json::from_str(pricer::spec::OPENAPI).expect("spec OpenAPI valide");
    let text = spec["components"]["schemas"]
        .to_string()
        .replace("#/components/schemas/", "#/$defs/");
    serde_json::from_str(&text).expect("réécriture des $ref")
}

fn object(props: Value, required: &[&str]) -> Value {
    json!({ "type": "object", "properties": props, "required": required, "$defs": defs() })
}

fn tools() -> Vec<Tool> {
    let r = |n: &str| json!({ "$ref": format!("#/$defs/{n}") });
    vec![
        Tool {
            name: "list_engines",
            title: "Moteurs disponibles",
            description: "Liste les moteurs de pricing, les produits que chacun sait pricer et les plafonds de calcul.",
            schema: json!({ "type": "object", "properties": {} }),
        },
        Tool {
            name: "price_option",
            title: "Pricer une option",
            description: "Prix et grecques d'une option (vanille européenne/américaine ou asiatique arithmétique). \
                Sans 'engine', tous les moteurs compatibles sont lancés en parallèle : utile pour recouper un prix.",
            schema: object(
                json!({
                    "instrument": r("Instrument"),
                    "market": r("Market"),
                    "engine": { "type": "string", "enum": ["bs", "tree", "mc", "pde"] },
                    "params": r("Params")
                }),
                &["instrument", "market"],
            ),
        },
        Tool {
            name: "batch_price",
            title: "Pricer un lot",
            description: "Price jusqu'à 10 000 requêtes indépendantes en parallèle (même format que price_option). \
                L'ordre est conservé, une erreur n'affecte que son élément.",
            schema: object(
                json!({ "requests": { "type": "array", "items": r("PriceRequest") } }),
                &["requests"],
            ),
        },
        Tool {
            name: "implied_vol",
            title: "Volatilité implicite",
            description: "Volatilité implicite d'une option européenne à partir de son prix observé.",
            schema: object(json!({ "quote": r("IvRequest") }), &["quote"]),
        },
        Tool {
            name: "implied_vol_surface",
            title: "Surface de volatilité implicite",
            description: "Vols implicites d'un ensemble de cotations (strikes × maturités), calculées en parallèle.",
            schema: object(
                json!({ "quotes": { "type": "array", "items": r("IvRequest") } }),
                &["quotes"],
            ),
        },
        Tool {
            name: "greeks_profile",
            title: "Profil prix et grecques",
            description: "Prix, payoff, delta et gamma d'une option sur une plage de spots (spot_min à spot_max).",
            schema: object(
                json!({
                    "instrument": r("Instrument"),
                    "market": r("Market"),
                    "engine": { "type": "string" },
                    "spot_min": { "type": "number" },
                    "spot_max": { "type": "number" },
                    "points": { "type": "integer", "default": 61, "maximum": 401 },
                    "params": r("Params")
                }),
                &["instrument", "market", "spot_min", "spot_max"],
            ),
        },
    ]
}

/// Erreur d'un outil : rendue à l'agent (isError), pas comme erreur de protocole.
fn tool_error(msg: impl std::fmt::Display) -> Value {
    json!({ "content": [{ "type": "text", "text": msg.to_string() }], "isError": true })
}

fn tool_ok(v: Value) -> Value {
    // structuredContent doit être un objet JSON
    let structured = if v.is_object() {
        v
    } else {
        json!({ "results": v })
    };
    json!({
        "content": [{ "type": "text", "text": serde_json::to_string_pretty(&structured).unwrap_or_default() }],
        "structuredContent": structured,
        "isError": false
    })
}

fn parse<T: serde::de::DeserializeOwned>(v: Value) -> Result<T, String> {
    serde_json::from_value(v).map_err(|e| format!("arguments invalides : {e}"))
}

fn call_tool(svc: &Service, name: &str, args: Value) -> Value {
    let out: Result<Value, String> = (|| {
        let to_v = |r: Result<Value, PricingError>| r.map_err(|e| e.to_string());
        match name {
            "list_engines" => Ok(json!({ "engines": svc.engines(), "limits": svc.limits })),
            "price_option" => to_v(svc.price(&parse::<PriceRequest>(args)?).map(|r| json!(r))),
            "batch_price" => {
                let reqs: Vec<PriceRequest> = parse(args["requests"].clone())?;
                to_v(svc.batch(&reqs).map(|r| json!(r)))
            }
            "implied_vol" => {
                let q: IvRequest = parse(args["quote"].clone())?;
                to_v(svc.implied_vol(&q).map(|r| json!(r)))
            }
            "implied_vol_surface" => {
                let qs: Vec<IvRequest> = parse(args["quotes"].clone())?;
                to_v(svc.implied_vol_batch(&qs).map(|r| json!(r)))
            }
            "greeks_profile" => to_v(
                svc.profile(&parse::<ProfileRequest>(args)?)
                    .map(|r| json!(r)),
            ),
            other => Err(format!("outil inconnu : {other}")),
        }
    })();
    match out {
        Ok(v) => tool_ok(v),
        Err(e) => tool_error(e),
    }
}

/// Traite un message JSON-RPC ; `None` pour une notification (pas de réponse).
fn handle(svc: &Service, msg: &Value) -> Option<Value> {
    let id = msg.get("id").cloned()?; // sans id : notification
    let method = msg["method"].as_str().unwrap_or("");
    let params = msg.get("params").cloned().unwrap_or(json!({}));
    let result = match method {
        "initialize" => {
            let asked = params["protocolVersion"].as_str().unwrap_or("");
            let version = PROTOCOL_VERSIONS
                .iter()
                .find(|v| **v == asked)
                .unwrap_or(&PROTOCOL_VERSIONS[0]);
            Ok(json!({
                "protocolVersion": version,
                "capabilities": { "tools": { "listChanged": false } },
                "serverInfo": { "name": "pricer", "title": "pricing-engine", "version": env!("CARGO_PKG_VERSION") },
                "instructions": INSTRUCTIONS
            }))
        }
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({
            "tools": tools().into_iter().map(|t| json!({
                "name": t.name,
                "title": t.title,
                "description": t.description,
                "inputSchema": t.schema,
                "annotations": { "readOnlyHint": true, "idempotentHint": true, "openWorldHint": false }
            })).collect::<Vec<_>>()
        })),
        "tools/call" => {
            let name = params["name"].as_str().unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or(json!({}));
            Ok(call_tool(svc, name, args))
        }
        _ => Err(json!({ "code": -32601, "message": format!("méthode inconnue : {method}") })),
    };
    Some(match result {
        Ok(r) => json!({ "jsonrpc": "2.0", "id": id, "result": r }),
        Err(e) => json!({ "jsonrpc": "2.0", "id": id, "error": e }),
    })
}

fn main() {
    let svc = Service::default();
    let stdin = std::io::stdin();
    let mut out = std::io::stdout().lock();
    eprintln!("pricer-mcp {} prêt (stdio)", env!("CARGO_PKG_VERSION"));
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<Value>(&line) {
            Ok(msg) => handle(&svc, &msg),
            Err(e) => Some(json!({ "jsonrpc": "2.0", "id": null,
                                   "error": { "code": -32700, "message": format!("JSON invalide : {e}") } })),
        };
        if let Some(r) = reply {
            if writeln!(out, "{r}").and_then(|_| out.flush()).is_err() {
                break; // client parti
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rpc(method: &str, params: Value) -> Value {
        handle(
            &Service::default(),
            &json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params }),
        )
        .unwrap()
    }

    #[test]
    fn poignee_de_main() {
        let r = rpc(
            "initialize",
            json!({ "protocolVersion": "2025-03-26", "capabilities": {} }),
        );
        assert_eq!(r["result"]["protocolVersion"], "2025-03-26");
        assert!(r["result"]["capabilities"]["tools"].is_object());
        let r = rpc("initialize", json!({ "protocolVersion": "1999-01-01" }));
        assert_eq!(r["result"]["protocolVersion"], PROTOCOL_VERSIONS[0]);
        assert!(handle(
            &Service::default(),
            &json!({ "jsonrpc": "2.0", "method": "notifications/initialized" })
        )
        .is_none());
    }

    #[test]
    fn schemas_auto_suffisants() {
        let r = rpc("tools/list", json!({}));
        let tools = r["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 6);
        for t in tools {
            let s = t["inputSchema"].to_string();
            assert!(
                !s.contains("#/components/"),
                "{} garde une référence OpenAPI",
                t["name"]
            );
            for r in s.split("\"#/$defs/").skip(1) {
                let name = &r[..r.find('"').unwrap()];
                assert!(
                    t["inputSchema"]["$defs"][name].is_object(),
                    "$defs/{name} manquant"
                );
            }
        }
    }

    #[test]
    fn appel_price_option() {
        let r = rpc(
            "tools/call",
            json!({ "name": "price_option", "arguments": {
                "instrument": { "type": "vanilla", "kind": "put", "exercise": "american", "strike": 50, "expiry": 0.41667 },
                "market": { "spot": 50, "rate": 0.1, "vol": 0.4 } } }),
        );
        let res = &r["result"];
        assert_eq!(res["isError"], false);
        let q = res["structuredContent"]["quotes"].as_array().unwrap();
        assert_eq!(q.len(), 2); // arbre et EDP
        assert!((q[0]["price"].as_f64().unwrap() - 4.28).abs() < 0.01);
    }

    #[test]
    fn erreurs_rendues_a_l_agent() {
        let r = rpc(
            "tools/call",
            json!({ "name": "implied_vol", "arguments": { "quote": {
            "kind": "call", "strike": 40, "expiry": 0.5, "spot": 42, "rate": 0.1, "price": 99 } } }),
        );
        assert_eq!(r["result"]["isError"], true);
        assert!(r["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("non-arbitrage"));
        let r = rpc(
            "tools/call",
            json!({ "name": "price_option", "arguments": { "market": {} } }),
        );
        assert_eq!(r["result"]["isError"], true);
        let r = rpc("nimporte/quoi", json!({}));
        assert_eq!(r["error"]["code"], -32601);
    }

    #[test]
    fn surface_en_objet_structure() {
        let q = json!({ "kind": "call", "strike": 40, "expiry": 0.5, "spot": 42, "rate": 0.1, "price": 4.759422 });
        let r = rpc(
            "tools/call",
            json!({ "name": "implied_vol_surface", "arguments": { "quotes": [q, q] } }),
        );
        let res = &r["result"]["structuredContent"]["results"];
        assert_eq!(res.as_array().unwrap().len(), 2);
    }
}
