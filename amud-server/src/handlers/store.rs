use super::imports::*;
use amud_protocol::StoreJobRequest;
use axum::extract::Path as AxumPath;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::Json;
use futures_util::stream::{self, Stream};
use serde_json::{json, Value};
use std::convert::Infallible;
use std::time::Duration;

fn admin_json(
    headers: &HeaderMap,
    state: &AppState,
) -> Result<crate::models::Session, Box<Response>> {
    require_admin_session(headers, &state.sessions)
}

fn csrf_ok(headers: &HeaderMap, state: &AppState) -> bool {
    validate_csrf(headers, &state.sessions, None)
}

fn nodes_payload(state: &AppState) -> Value {
    let meta = state.nodes_meta.read().unwrap();
    let nodes: Vec<Value> = meta
        .iter()
        .map(|(tag, node)| {
            json!({
                "id": tag,
                "connected": node.connected,
                "capabilities": node.capabilities,
                "platform": node.platform,
                "store": node.connected && node.capabilities.iter().any(|c| c == "store"),
            })
        })
        .collect();
    json!(nodes)
}

/// A node may take Store jobs only while its agent is connected and reports the
/// `store` capability, which the agent sets after checking for the Compose
/// plugin and a valid catalog. The Docker socket alone is not enough.
fn node_store_error(state: &AppState, node_id: &str) -> Option<&'static str> {
    let meta = state.nodes_meta.read().unwrap();
    match meta.get(node_id) {
        None => Some("Unknown node"),
        Some(node) if !node.connected => Some("Agent not connected"),
        Some(node) if !node.capabilities.iter().any(|c| c == "store") => Some(
            "This node cannot run Store jobs: its agent needs Docker, the Docker Compose plugin and the Store catalog (see the agent log)",
        ),
        Some(_) => None,
    }
}

pub async fn store_page_handler(
    Extension(csp): Extension<CspNonce>,
    headers: HeaderMap,
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    let session = match require_admin_session(&headers, &state.sessions) {
        Ok(s) => s,
        Err(_) => return Redirect::to("/login").into_response(),
    };
    crate::activity::signal_gui_session_start(&state);
    let settings = state.settings_cache.read().unwrap().clone();
    let branding = branding_from_settings(&settings);
    let csrf_token = csrf_token_for_session(&headers, &state.sessions);
    let root_css = build_root_css(&branding);
    let app_version = option_env!("GIT_TAG").unwrap_or(env!("CARGO_PKG_VERSION"));
    let tmpl = include_str!("../../../ui/templates/store.html");
    let mut result = crate::i18n::render_template(tmpl, &branding.ui_language)
        .replace("/* ROOT_CSS */", &root_css)
        .replace("{{app_name}}", &escape_html(&branding.app_name))
        .replace("{{app_version}}", app_version)
        .replace("{{csrf_token}}", &escape_html(&csrf_token))
        .replace("{{username}}", &escape_html(&session.username));
    result = apply_app_logo_template(result, &branding.app_logo, &branding.app_name);
    result = apply_branding_head(result, &branding);
    Html(apply_csp_nonce(result, &csp.0)).into_response()
}

pub async fn store_catalog_handler(
    headers: HeaderMap,
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    if let Err(resp) = admin_json(&headers, &state) {
        return (*resp).into_response();
    }
    let catalog = with_db(state.db.clone(), crate::store::catalog_or_load).await;
    match catalog {
        Ok(catalog) => api_json(
            StatusCode::OK,
            crate::store::catalog_list_json(&catalog, nodes_payload(&state)),
        )
        .into_response(),
        Err(err) => {
            api_json(StatusCode::INTERNAL_SERVER_ERROR, json!({ "error": err })).into_response()
        }
    }
}

pub async fn store_catalog_item_handler(
    headers: HeaderMap,
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
) -> impl IntoResponse {
    if let Err(resp) = admin_json(&headers, &state) {
        return (*resp).into_response();
    }
    let catalog = with_db(state.db.clone(), crate::store::catalog_or_load).await;
    match catalog {
        Ok(catalog) => match catalog.get(&id) {
            Some(manifest) => {
                api_json(StatusCode::OK, crate::store::manifest_json(manifest)).into_response()
            }
            None => {
                api_json(StatusCode::NOT_FOUND, json!({ "error": "unknown app" })).into_response()
            }
        },
        Err(err) => {
            api_json(StatusCode::INTERNAL_SERVER_ERROR, json!({ "error": err })).into_response()
        }
    }
}

#[derive(serde::Deserialize)]
pub struct StoreBody {
    pub app_id: String,
    #[serde(default)]
    pub node_id: Option<String>,
    #[serde(default)]
    pub driver: Option<String>,
    #[serde(default)]
    pub inputs: Option<Value>,
    #[serde(default)]
    pub register: Option<bool>,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub api_key: Option<String>,
}

pub async fn store_dry_run_handler(
    headers: HeaderMap,
    State(state): State<Arc<AppState>>,
    Json(body): Json<StoreBody>,
) -> impl IntoResponse {
    if let Err(resp) = admin_json(&headers, &state) {
        return (*resp).into_response();
    }
    if !csrf_ok(&headers, &state) {
        return csrf_forbidden_response().into_response();
    }
    let driver = body.driver.clone().unwrap_or_else(|| "docker".into());
    let provided = crate::store::parse_inputs(body.inputs.as_ref());
    let catalog = with_db(state.db.clone(), crate::store::catalog_or_load).await;
    let Ok(catalog) = catalog else {
        return api_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "catalog unavailable" }),
        )
        .into_response();
    };
    let Some(manifest) = catalog.get(&body.app_id) else {
        return api_json(StatusCode::NOT_FOUND, json!({ "error": "unknown app" })).into_response();
    };
    match crate::store::validated_inputs(manifest, &provided)
        .and_then(|inputs| amud_store_core::dry_run_plan(manifest, &driver, &inputs))
    {
        Ok(plan) => api_json(
            StatusCode::OK,
            serde_json::to_value(plan).unwrap_or(json!({})),
        )
        .into_response(),
        Err(err) => api_json(StatusCode::BAD_REQUEST, json!({ "error": err })).into_response(),
    }
}

async fn enqueue_job(state: &Arc<AppState>, body: StoreBody, action: &str) -> Response {
    let node_id = body
        .node_id
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "Local".into());
    let driver = body.driver.clone().unwrap_or_else(|| "docker".into());
    let provided = crate::store::parse_inputs(body.inputs.as_ref());
    let register = body.register.unwrap_or(false);
    let app_id = body.app_id.clone();
    let action_owned = action.to_string();
    let job_id = generate_session_token();

    // Refuse before anything is written, so a node that cannot run the job
    // leaves no job row and no half-made lockfile entry behind.
    if let Some(reason) = node_store_error(state, &node_id) {
        return api_json(StatusCode::CONFLICT, json!({ "error": reason }));
    }

    let prepared = {
        let db = state.db.lock().unwrap();
        let catalog = match crate::store::catalog_or_load(&db) {
            Ok(c) => c,
            Err(err) => {
                return api_json(StatusCode::INTERNAL_SERVER_ERROR, json!({ "error": err }));
            }
        };
        let Some(manifest) = catalog.get(&app_id).cloned() else {
            return api_json(StatusCode::NOT_FOUND, json!({ "error": "unknown app" }));
        };
        let inputs = if action == "remove" || action == "status" {
            let stored: String = db
                .query_row(
                    "SELECT inputs_json FROM store_installed WHERE node_id = ? AND app_id = ?",
                    params![node_id, app_id],
                    |r| r.get(0),
                )
                .unwrap_or_else(|_| "{}".into());
            crate::store::decrypt_store_inputs(&manifest, &stored)
        } else {
            match crate::store::validated_inputs(&manifest, &provided) {
                Ok(v) => v,
                Err(err) => return api_json(StatusCode::BAD_REQUEST, json!({ "error": err })),
            }
        };
        if let Err(err) =
            crate::store::insert_job(&db, &job_id, &node_id, &app_id, &action_owned, register)
        {
            return api_json(StatusCode::INTERNAL_SERVER_ERROR, json!({ "error": err }));
        }
        if action == "install" || action == "upgrade" {
            crate::store::upsert_installed(
                &db,
                &node_id,
                &manifest,
                &driver,
                &inputs,
                "installing",
                false,
            );
        }
        (inputs, driver)
    };

    let (inputs, driver) = prepared;
    let payload = StoreJobRequest {
        action: "store_job".into(),
        id: job_id.clone(),
        job_action: action.to_string(),
        app_id,
        driver,
        inputs,
    };
    if let Some(handle) = crate::agent::agent_session_for(state, &node_id) {
        if let Ok(serialized) = serde_json::to_string(&payload) {
            let _ = handle.tx.send(format!("{serialized}\n"));
            return api_json(
                StatusCode::ACCEPTED,
                json!({ "job_id": job_id, "state": "queued" }),
            );
        }
    }
    with_db(state.db.clone(), {
        let job_id = job_id.clone();
        move |db| {
            crate::store::finish_job(db, &job_id, false, Some("Agent not connected"), None);
        }
    })
    .await;
    api_json(
        StatusCode::SERVICE_UNAVAILABLE,
        json!({ "error": "Agent not connected", "job_id": job_id }),
    )
}

pub async fn store_install_handler(
    headers: HeaderMap,
    State(state): State<Arc<AppState>>,
    Json(body): Json<StoreBody>,
) -> impl IntoResponse {
    if let Err(resp) = admin_json(&headers, &state) {
        return (*resp).into_response();
    }
    if !csrf_ok(&headers, &state) {
        return csrf_forbidden_response().into_response();
    }
    enqueue_job(&state, body, "install").await.into_response()
}

pub async fn store_upgrade_handler(
    headers: HeaderMap,
    State(state): State<Arc<AppState>>,
    Json(body): Json<StoreBody>,
) -> impl IntoResponse {
    if let Err(resp) = admin_json(&headers, &state) {
        return (*resp).into_response();
    }
    if !csrf_ok(&headers, &state) {
        return csrf_forbidden_response().into_response();
    }
    enqueue_job(&state, body, "upgrade").await.into_response()
}

pub async fn store_remove_handler(
    headers: HeaderMap,
    State(state): State<Arc<AppState>>,
    Json(body): Json<StoreBody>,
) -> impl IntoResponse {
    if let Err(resp) = admin_json(&headers, &state) {
        return (*resp).into_response();
    }
    if !csrf_ok(&headers, &state) {
        return csrf_forbidden_response().into_response();
    }
    enqueue_job(&state, body, "remove").await.into_response()
}

pub async fn store_job_handler(
    headers: HeaderMap,
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
) -> impl IntoResponse {
    if let Err(resp) = admin_json(&headers, &state) {
        return (*resp).into_response();
    }
    let job = with_db(state.db.clone(), move |db| crate::store::job_json(db, &id)).await;
    match job {
        Some(job) => api_json(StatusCode::OK, job).into_response(),
        None => api_json(StatusCode::NOT_FOUND, json!({ "error": "unknown job" })).into_response(),
    }
}

pub async fn store_job_events_handler(
    headers: HeaderMap,
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
) -> impl IntoResponse {
    if let Err(resp) = admin_json(&headers, &state) {
        return (*resp).into_response();
    }
    let stream = job_event_stream(state, id);
    Sse::new(stream)
        .keep_alive(KeepAlive::new().interval(Duration::from_secs(10)))
        .into_response()
}

fn job_event_stream(
    state: Arc<AppState>,
    id: String,
) -> impl Stream<Item = Result<Event, Infallible>> {
    stream::unfold(
        (state, id, 0usize, false),
        |(state, id, sent, done)| async move {
            if done {
                return None;
            }
            tokio::time::sleep(Duration::from_millis(400)).await;
            let snapshot = {
                let db = state.db.lock().unwrap();
                crate::store::job_json(&db, &id)
            };
            let Some(job) = snapshot else {
                let event = Event::default().event("error").data("unknown job");
                return Some((Ok(event), (state, id, sent, true)));
            };
            let log = job["log_text"].as_str().unwrap_or("").to_string();
            let next = log.len();
            let chunk = if next > sent {
                log[sent..].to_string()
            } else {
                String::new()
            };
            let state_name = job["state"].as_str().unwrap_or("").to_string();
            let finished = state_name == "succeeded" || state_name == "failed";
            let payload = json!({
                "state": state_name,
                "chunk": chunk,
                "log_text": log,
            });
            let event = Event::default().event("log").data(payload.to_string());
            Some((Ok(event), (state, id, next, finished)))
        },
    )
}

pub async fn store_installed_handler(
    headers: HeaderMap,
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    if let Err(resp) = admin_json(&headers, &state) {
        return (*resp).into_response();
    }
    let payload = with_db(state.db.clone(), crate::store::installed_json).await;
    api_json(StatusCode::OK, payload).into_response()
}

pub async fn store_adopt_handler(
    headers: HeaderMap,
    State(state): State<Arc<AppState>>,
    Json(body): Json<StoreBody>,
) -> impl IntoResponse {
    if let Err(resp) = admin_json(&headers, &state) {
        return (*resp).into_response();
    }
    if !csrf_ok(&headers, &state) {
        return csrf_forbidden_response().into_response();
    }
    let node_id = body
        .node_id
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "Local".into());
    let provided = crate::store::parse_inputs(body.inputs.as_ref());
    let app_id = body.app_id.clone();
    let url = body.url.clone();
    let api_key = body.api_key.clone();
    let result = with_db(state.db.clone(), move |db| {
        let catalog = crate::store::catalog_or_load(db)?;
        let manifest = catalog
            .get(&app_id)
            .ok_or_else(|| "unknown app".to_string())?;
        let inputs = if provided.is_empty() {
            crate::store::validated_inputs(manifest, &provided).unwrap_or(provided)
        } else {
            crate::store::validated_inputs(manifest, &provided)?
        };
        crate::store::adopt_app(
            db,
            &node_id,
            manifest,
            &inputs,
            url.as_deref(),
            api_key.as_deref(),
        )
    })
    .await;
    match result {
        Ok(id) => {
            api_json(StatusCode::OK, json!({ "app_id": id, "adopted": true })).into_response()
        }
        Err(err) => api_json(StatusCode::BAD_REQUEST, json!({ "error": err })).into_response(),
    }
}

pub async fn store_register_handler(
    headers: HeaderMap,
    State(state): State<Arc<AppState>>,
    Json(body): Json<StoreBody>,
) -> impl IntoResponse {
    if let Err(resp) = admin_json(&headers, &state) {
        return (*resp).into_response();
    }
    if !csrf_ok(&headers, &state) {
        return csrf_forbidden_response().into_response();
    }
    let node_id = body
        .node_id
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "Local".into());
    let app_id = body.app_id.clone();
    let result = with_db(state.db.clone(), move |db| {
        crate::store::register_installed_app(db, &node_id, &app_id)
    })
    .await;
    match result {
        Ok(id) => {
            api_json(StatusCode::OK, json!({ "app_id": id, "registered": true })).into_response()
        }
        Err(err) => api_json(StatusCode::BAD_REQUEST, json!({ "error": err })).into_response(),
    }
}
