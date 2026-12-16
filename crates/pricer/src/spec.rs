//! Spécification OpenAPI 3.1 de l'API : source unique des schémas JSON.
//!
//! Servie telle quelle par `pricer-api` (GET /v1/openapi.json) et réutilisée par
//! `pricer-mcp` pour décrire les entrées de ses outils : un seul endroit à tenir
//! à jour quand le format des requêtes change.

/// Le document OpenAPI brut.
pub const OPENAPI: &str = include_str!("../spec/openapi.json");
