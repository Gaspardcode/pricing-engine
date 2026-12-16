//! `pricer-api` : API HTTP JSON du moteur, et interface web.
//!
//!     PRICER_ADDR=127.0.0.1:8080 pricer-api
//!
//! Routes (spécification complète : GET /v1/openapi.json) :
//!     GET  /                    interface web
//!     GET  /v1/health
//!     GET  /v1/engines          moteurs et produits pris en charge
//!     POST /v1/price            un produit, un moteur ou tous en parallèle
//!     POST /v1/batch            lot de requêtes de prix, parallélisé
//!     POST /v1/implied-vol      une cotation -> vol implicite
//!     POST /v1/implied-vol/batch  lot de cotations (surface), parallélisé
//!     POST /v1/profile          prix et grecques en fonction du spot
//!
//! Les calculs sont CPU-bound : ils tournent hors du runtime async
//! (`spawn_blocking`), et un sémaphore borne le nombre de calculs simultanés
//! pour ne pas sur-souscrire les cœurs déjà utilisés par rayon.

use std::sync::Arc;

use axum::extract::{Json, State};
use axum::http::{header, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use pricer::service::{IvRequest, PriceRequest, ProfileRequest};
use pricer::{PricingError, Service};
use serde::Serialize;
use tokio::sync::Semaphore;

const INDEX: &str = include_str!("../static/index.html");
use pricer::spec::OPENAPI;

#[derive(Clone)]
struct AppState {
    service: Arc<Service>,
    permits: Arc<Semaphore>,
}

/// Erreur HTTP : code + corps JSON `{ "error": ..., "detail": ... }`.
struct ApiError(StatusCode, serde_json::Value);

impl From<PricingError> for ApiError {
    fn from(e: PricingError) -> Self {
        let code = match e {
            PricingError::UnknownEngine(_) => StatusCode::NOT_FOUND,
            PricingError::Unsupported { .. } | PricingError::ImpliedVol(_) => {
                StatusCode::UNPROCESSABLE_ENTITY
            }
            PricingError::Invalid(_) => StatusCode::BAD_REQUEST,
        };
        let mut body = serde_json::to_value(&e).unwrap_or_default();
        body["message"] = e.to_string().into();
        ApiError(code, body)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(self.1)).into_response()
    }
}

/// Exécute un calcul hors du runtime, sous sémaphore.
async fn compute<T, F>(st: &AppState, f: F) -> Result<Json<T>, ApiError>
where
    T: Serialize + Send + 'static,
    F: FnOnce(&Service) -> Result<T, PricingError> + Send + 'static,
{
    let _permit = st
        .permits
        .clone()
        .acquire_owned()
        .await
        .expect("sémaphore jamais fermé");
    let svc = st.service.clone();
    tokio::task::spawn_blocking(move || f(&svc))
        .await
        .map_err(|e| {
            ApiError(
                StatusCode::INTERNAL_SERVER_ERROR,
                serde_json::json!({"error": e.to_string()}),
            )
        })?
        .map(Json)
        .map_err(ApiError::from)
}

async fn price(
    State(st): State<AppState>,
    Json(req): Json<PriceRequest>,
) -> Result<impl IntoResponse, ApiError> {
    compute(&st, move |s| s.price(&req)).await
}

async fn batch(
    State(st): State<AppState>,
    Json(reqs): Json<Vec<PriceRequest>>,
) -> Result<impl IntoResponse, ApiError> {
    compute(&st, move |s| s.batch(&reqs)).await
}

async fn implied_vol(
    State(st): State<AppState>,
    Json(req): Json<IvRequest>,
) -> Result<impl IntoResponse, ApiError> {
    compute(&st, move |s| s.implied_vol(&req)).await
}

async fn implied_vol_batch(
    State(st): State<AppState>,
    Json(reqs): Json<Vec<IvRequest>>,
) -> Result<impl IntoResponse, ApiError> {
    compute(&st, move |s| s.implied_vol_batch(&reqs)).await
}

async fn profile(
    State(st): State<AppState>,
    Json(req): Json<ProfileRequest>,
) -> Result<impl IntoResponse, ApiError> {
    compute(&st, move |s| s.profile(&req)).await
}

async fn engines(State(st): State<AppState>) -> impl IntoResponse {
    Json(serde_json::json!({ "engines": st.service.engines(), "limits": st.service.limits }))
}

async fn health() -> impl IntoResponse {
    Json(serde_json::json!({ "status": "ok", "version": env!("CARGO_PKG_VERSION") }))
}

fn app(service: Service) -> Router {
    let st = AppState {
        service: Arc::new(service),
        permits: Arc::new(Semaphore::new(
            std::thread::available_parallelism().map_or(4, |n| n.get()),
        )),
    };
    Router::new()
        .route("/", get(|| async { Html(INDEX) }))
        .route(
            "/v1/openapi.json",
            get(|| async { ([(header::CONTENT_TYPE, "application/json")], OPENAPI) }),
        )
        .route("/v1/health", get(health))
        .route("/v1/engines", get(engines))
        .route("/v1/price", post(price))
        .route("/v1/batch", post(batch))
        .route("/v1/implied-vol", post(implied_vol))
        .route("/v1/implied-vol/batch", post(implied_vol_batch))
        .route("/v1/profile", post(profile))
        .with_state(st)
}

#[tokio::main]
async fn main() {
    let addr = std::env::var("PRICER_ADDR").unwrap_or_else(|_| "127.0.0.1:8080".into());
    let listener = tokio::net::TcpListener::bind(&addr)
        .await
        .unwrap_or_else(|e| {
            eprintln!("impossible d'écouter sur {addr} : {e}");
            std::process::exit(1)
        });
    eprintln!(
        "pricer-api sur http://{addr}  (interface web : /, spécification : /v1/openapi.json)"
    );
    axum::serve(listener, app(Service::default()))
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await
        .expect("serveur HTTP");
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    async fn call(method: &str, uri: &str, body: &str) -> (StatusCode, serde_json::Value) {
        let req = Request::builder()
            .method(method)
            .uri(uri)
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let resp = app(Service::default()).oneshot(req).await.unwrap();
        let code = resp.status();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        (
            code,
            serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null),
        )
    }

    const CALL: &str = r#"{"instrument":{"type":"vanilla","kind":"call","strike":40,"expiry":0.5},
                           "market":{"spot":42,"rate":0.1,"vol":0.2}"#;

    #[tokio::test]
    async fn prix_tous_moteurs() {
        let (code, v) = call("POST", "/v1/price", &format!("{CALL}}}")).await;
        assert_eq!(code, StatusCode::OK);
        let q = v["quotes"].as_array().unwrap();
        assert_eq!(q.len(), 4);
        assert!((q[0]["price"].as_f64().unwrap() - 4.7594).abs() < 1e-4);
        assert!(q[0]["delta"].is_null() && q[0]["greeks"]["delta"].is_number());
    }

    #[tokio::test]
    async fn erreurs_http() {
        let (code, v) = call(
            "POST",
            "/v1/price",
            &format!(r#"{CALL},"engine":"heston"}}"#),
        )
        .await;
        assert_eq!(code, StatusCode::NOT_FOUND);
        assert_eq!(v["error"], "unknown_engine");
        let am = CALL.replace(r#""kind":"call""#, r#""kind":"put","exercise":"american""#);
        let (code, _) = call("POST", "/v1/price", &format!(r#"{am},"engine":"bs"}}"#)).await;
        assert_eq!(code, StatusCode::UNPROCESSABLE_ENTITY);
        let (code, _) = call(
            "POST",
            "/v1/price",
            &format!("{}}}", CALL.replace("0.2}", "-0.2}")),
        )
        .await;
        assert_eq!(code, StatusCode::BAD_REQUEST);
        let (code, _) = call("POST", "/v1/price", "{pas du json").await;
        assert!(code.is_client_error());
    }

    #[tokio::test]
    async fn vol_implicite_et_lot() {
        let (code, v) = call(
            "POST",
            "/v1/implied-vol",
            r#"{"kind":"call","strike":40,"expiry":0.5,"spot":42,"rate":0.1,"price":4.759422}"#,
        )
        .await;
        assert_eq!(code, StatusCode::OK);
        assert!((v["implied_vol"].as_f64().unwrap() - 0.2).abs() < 1e-5);
        let one = format!(r#"{CALL},"engine":"bs"}}"#);
        let (code, v) = call("POST", "/v1/batch", &format!("[{one},{one}]")).await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(v.as_array().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn catalogue_ui_et_spec() {
        let (code, v) = call("GET", "/v1/engines", "").await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(v["engines"].as_array().unwrap().len(), 4);
        let spec: serde_json::Value = serde_json::from_str(OPENAPI).expect("openapi.json valide");
        assert_eq!(spec["openapi"], "3.1.0");
        assert!(INDEX.contains("/v1/price"));
    }
}
