//! HTTP API for kubbot. `POST /diagnose` and `POST /ask` answer with NDJSON: one `service::Event`
//! per line as the work progresses, the answer last. `GET /healthz` for the probes.
//!
//! Errors carry fixed messages, never the parser's: they're about our API, and nothing the caller
//! sent is echoed back. Logs say what happened and how long it took, never what was asked or
//! answered: questions, evidence and answers can all hold sensitive text.

use std::convert::Infallible;
use std::time::Instant;

use axum::body::Body;
use axum::extract::rejection::JsonRejection;
use axum::extract::{DefaultBodyLimit, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::stream;
use serde::Deserialize;
use serde_json::json;

use crate::diagnosis::Problem;
use crate::service::{Event, Failure, Rejected, Request, Service};

/// A problem or a question is a few hundred bytes; anything bigger isn't from kubbot.
pub const MAX_BODY_BYTES: usize = 4096;

pub fn router(service: Service) -> Router {
    Router::new()
        .route("/diagnose", post(diagnose))
        .route("/ask", post(ask))
        .route("/healthz", get(healthz))
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        .with_state(service)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Question {
    question: String,
}

async fn diagnose(
    State(service): State<Service>,
    body: Result<Json<Problem>, JsonRejection>,
) -> Response {
    match body {
        Ok(Json(problem)) => respond(&service, "diagnose", Request::Diagnose(problem)),
        Err(rejection) => rejected("diagnose", &rejection),
    }
}

async fn ask(
    State(service): State<Service>,
    body: Result<Json<Question>, JsonRejection>,
) -> Response {
    match body {
        Ok(Json(Question { question })) => respond(&service, "ask", Request::Ask(question)),
        Err(rejection) => rejected("ask", &rejection),
    }
}

/// Liveness and readiness: the process answers. Not llama-server's health: kubsage restarting
/// because the model is asleep or down would fix nothing, and requests already report
/// `unavailable`.
async fn healthz() -> &'static str {
    "ok"
}

fn respond(service: &Service, endpoint: &'static str, request: Request) -> Response {
    match service.submit(request) {
        Ok(events) => stream_events(endpoint, events),
        Err(Rejected::Busy) => {
            log(endpoint, "busy", 0);
            error(StatusCode::SERVICE_UNAVAILABLE, "busy")
        }
        Err(Rejected::Invalid(why)) => {
            log(endpoint, "invalid", 0);
            error(StatusCode::BAD_REQUEST, why)
        }
    }
}

fn rejected(endpoint: &'static str, rejection: &JsonRejection) -> Response {
    log(endpoint, "invalid", 0);
    match rejection.status() {
        StatusCode::PAYLOAD_TOO_LARGE => error(StatusCode::PAYLOAD_TOO_LARGE, "request too large"),
        // axum distinguishes 400/415/422; kubbot only needs to know the request was wrong.
        _ => error(StatusCode::BAD_REQUEST, "invalid request"),
    }
}

fn error(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({ "error": message }))).into_response()
}

fn stream_events(endpoint: &'static str, events: tokio::sync::mpsc::Receiver<Event>) -> Response {
    let outcome = Outcome {
        endpoint,
        start: Instant::now(),
        result: "abandoned",
    };
    let lines = stream::unfold((events, outcome), |(mut events, mut outcome)| async move {
        let event = events.recv().await?;
        match &event {
            Event::Done { .. } => outcome.result = "done",
            Event::Failed {
                reason: Failure::Timeout,
            } => outcome.result = "timeout",
            Event::Failed {
                reason: Failure::Unavailable,
            } => outcome.result = "unavailable",
            Event::Queued { .. } | Event::Step { .. } => {}
        }
        // Can't fail: the events are plain enums and strings.
        let mut line = serde_json::to_vec(&event).unwrap_or_default();
        line.push(b'\n');
        Some((Ok::<_, Infallible>(line), (events, outcome)))
    });
    (
        [(header::CONTENT_TYPE, "application/x-ndjson")],
        Body::from_stream(lines),
    )
        .into_response()
}

/// Logs the request when its stream ends, or when the client hangs up and the stream is dropped
/// mid-way (then it stays `abandoned`).
struct Outcome {
    endpoint: &'static str,
    start: Instant,
    result: &'static str,
}

impl Drop for Outcome {
    fn drop(&mut self) {
        log(self.endpoint, self.result, self.start.elapsed().as_millis());
    }
}

fn log(endpoint: &str, outcome: &str, millis: u128) {
    eprintln!("request endpoint={endpoint} outcome={outcome} ms={millis}");
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use axum::http::Request as HttpRequest;
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    use super::*;
    use crate::service::QUEUE;
    use crate::service::fake::Fake;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn post(path: &str, body: impl Into<Body>) -> Result<HttpRequest<Body>, axum::http::Error> {
        HttpRequest::post(path)
            .header(header::CONTENT_TYPE, "application/json")
            .body(body.into())
    }

    async fn send(
        router: &Router,
        request: HttpRequest<Body>,
    ) -> Result<(StatusCode, String), Box<dyn std::error::Error>> {
        let response = router.clone().oneshot(request).await?;
        let status = response.status();
        let body = response.into_body().collect().await?.to_bytes();
        Ok((status, String::from_utf8(body.to_vec())?))
    }

    fn app(delay: Duration) -> Router {
        router(Service::start(Fake::new(delay)))
    }

    #[tokio::test(start_paused = true)]
    async fn diagnose_streams_ndjson_events() -> TestResult {
        let problem = r#"{"kind":"container","namespace":"app-001","pod":"app-001-1","container":"app","reason":"CrashLoopBackOff"}"#;
        let response = app(Duration::from_secs(1))
            .oneshot(post("/diagnose", problem)?)
            .await?;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "application/x-ndjson"
        );
        let body = response.into_body().collect().await?.to_bytes();
        assert_eq!(
            String::from_utf8(body.to_vec())?,
            concat!(
                r#"{"event":"queued","position":1}"#,
                "\n",
                r#"{"event":"step","step":"inspecting the pod and its events"}"#,
                "\n",
                r#"{"event":"done","text":"the answer [1]"}"#,
                "\n",
            )
        );
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn bad_requests_get_fixed_messages() -> TestResult {
        let app = app(Duration::from_secs(1));
        let big = format!(r#"{{"question":"{}"}}"#, "x".repeat(MAX_BODY_BYTES));
        for (request, status, body) in [
            (
                post("/ask", r#"{"question":"q","extra":1}"#)?,
                StatusCode::BAD_REQUEST,
                r#"{"error":"invalid request"}"#,
            ),
            (
                post("/ask", "not json")?,
                StatusCode::BAD_REQUEST,
                r#"{"error":"invalid request"}"#,
            ),
            (
                post("/ask", big)?,
                StatusCode::PAYLOAD_TOO_LARGE,
                r#"{"error":"request too large"}"#,
            ),
            (
                post("/ask", r#"{"question":"  "}"#)?,
                StatusCode::BAD_REQUEST,
                r#"{"error":"empty question"}"#,
            ),
            (
                post(
                    "/diagnose",
                    r#"{"kind":"container","namespace":"x","pod":"a,b=c","container":"app","reason":"r"}"#,
                )?,
                StatusCode::BAD_REQUEST,
                r#"{"error":"invalid Kubernetes name"}"#,
            ),
        ] {
            assert_eq!(send(&app, request).await?, (status, body.to_owned()));
        }
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn busy_is_503() -> TestResult {
        let service = Service::start(Fake::new(Duration::from_secs(60)));
        let app = router(service.clone());
        // Fill the worker and the queue directly, keeping the streams so the jobs stay wanted.
        let _running = service.submit(Request::Ask("first".to_owned()));
        tokio::time::sleep(Duration::from_millis(1)).await;
        let _queued: Vec<_> = (0..QUEUE)
            .map(|_| service.submit(Request::Ask("waiting".to_owned())))
            .collect();
        assert_eq!(
            send(&app, post("/ask", r#"{"question":"one too many"}"#)?).await?,
            (
                StatusCode::SERVICE_UNAVAILABLE,
                r#"{"error":"busy"}"#.to_owned()
            )
        );
        Ok(())
    }

    #[tokio::test]
    async fn healthz_answers() -> TestResult {
        let request = HttpRequest::get("/healthz").body(Body::empty())?;
        assert_eq!(
            send(&app(Duration::ZERO), request).await?,
            (StatusCode::OK, "ok".to_owned())
        );
        Ok(())
    }
}
