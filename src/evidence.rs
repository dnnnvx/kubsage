//! Turns what the API returns (pod, events, previous log) into `Evidence`. Pure, so it's tested
//! with JSON fixtures; fetching lives in `collect`.
//!
//! Data minimization: only the fields a diagnosis needs are copied. `env`, `args` and volume
//! sources are never read, because that's where credentials sit; RBAC can't hide them (it picks
//! resources, not fields), so this code is the filter.

use k8s_openapi::api::core::v1::{ContainerStatus, Event as KubeEvent, Pod, Probe as KubeProbe};
use k8s_openapi::apimachinery::pkg::util::intstr::IntOrString;
use k8s_openapi::jiff::Timestamp;

use crate::diagnosis::{Event, Evidence, Exit, Probe, Resources};
use crate::redact::redact;

/// The log's share of the ~1,500-token prompt: ~2,000 chars is ~550 tokens. A character budget,
/// not a line count: 30 lines of verbose Go logging measured ~9,000 chars on the cluster.
const LOG_CHARS: usize = 2_000;
/// One line can't use the whole budget, so a long stack line leaves room for the lines before it.
pub(crate) const LINE_CHARS: usize = 300;
const EVENTS: usize = 5;
/// Every healthy start emits these, so they'd fill the `EVENTS` slots and push out the one that
/// explains the problem. Filtered by reason, not `type=Normal`: `Killing` ("failed liveness
/// probe, will be restarted") is Normal too, and it's evidence.
const ROUTINE: [&str; 5] = ["Scheduled", "Pulling", "Pulled", "Created", "Started"];

pub fn evidence(
    pod: &Pod,
    container: &str,
    events: &[KubeEvent],
    previous_log: Option<&str>,
    now: Timestamp,
) -> Evidence {
    let spec = pod
        .spec
        .as_ref()
        .and_then(|spec| spec.containers.iter().find(|c| c.name == container));
    let status = container_status(pod, container);
    let limits = spec
        .and_then(|c| c.resources.as_ref()?.limits.as_ref())
        .map(|limits| Resources {
            cpu: limits.get("cpu").map(|q| q.0.clone()),
            memory: limits.get("memory").map(|q| q.0.clone()),
        })
        .unwrap_or_default();
    Evidence {
        image: spec.and_then(|c| c.image.clone()),
        restarts: status.and_then(|s| u32::try_from(s.restart_count).ok()),
        last_exit: status.and_then(|s| last_exit(s, now)),
        limits,
        ports: spec
            .and_then(|c| c.ports.as_deref())
            .unwrap_or_default()
            .iter()
            .filter_map(|p| u16::try_from(p.container_port).ok())
            .collect(),
        probes: spec
            .map(|c| {
                [
                    ("liveness", &c.liveness_probe),
                    ("readiness", &c.readiness_probe),
                    ("startup", &c.startup_probe),
                ]
                .into_iter()
                .filter_map(|(kind, probe)| probe.as_ref().map(|p| self::probe(kind, p)))
                .collect()
            })
            .unwrap_or_default(),
        events: newest_events(events),
        previous_log: previous_log.and_then(log_tail),
    }
}

/// The container's state now: why it's waiting or terminated, or `Running`.
pub fn current_reason(pod: &Pod, container: &str) -> String {
    let state = container_status(pod, container).and_then(|s| s.state.as_ref());
    state
        .and_then(|s| s.waiting.as_ref()?.reason.clone())
        .or_else(|| state.and_then(|s| s.terminated.as_ref()?.reason.clone()))
        .or_else(|| state?.running.as_ref().map(|_| "Running".to_owned()))
        .unwrap_or_else(|| "Unknown".to_owned())
}

fn container_status<'a>(pod: &'a Pod, container: &str) -> Option<&'a ContainerStatus> {
    pod.status
        .as_ref()?
        .container_statuses
        .as_deref()?
        .iter()
        .find(|s| s.name == container)
}

/// The current termination if the container is stopped (e.g. just OOM-killed), otherwise the
/// previous one (a crash-looping container is `waiting`, and its crash is in `lastState`).
/// `now` is a parameter, not a clock read, so tests are deterministic.
fn last_exit(status: &ContainerStatus, now: Timestamp) -> Option<Exit> {
    let terminated = [&status.state, &status.last_state]
        .into_iter()
        .flatten()
        .find_map(|state| state.terminated.as_ref())?;
    Some(Exit {
        code: terminated.exit_code,
        reason: terminated
            .reason
            .clone()
            .unwrap_or_else(|| "no reason".to_owned()),
        // Clock skew between node and caller can make it negative: read that as "just now".
        finished_secs_ago: terminated
            .finished_at
            .as_ref()
            .and_then(|t| u64::try_from(now.duration_since(t.0).as_secs().max(0)).ok()),
    })
}

fn probe(kind: &str, probe: &KubeProbe) -> Probe {
    let target = if let Some(http) = &probe.http_get {
        format!(
            "http-get :{}{}",
            port(&http.port),
            http.path.as_deref().unwrap_or("")
        )
    } else if let Some(tcp) = &probe.tcp_socket {
        format!("tcp-socket :{}", port(&tcp.port))
    } else if let Some(grpc) = &probe.grpc {
        format!("grpc :{}", grpc.port)
    } else if let Some(exec) = &probe.exec {
        // A command line can carry a token (`curl -H 'Authorization: Bearer …'`), so it's
        // treated like a log line.
        let command = exec.command.as_deref().unwrap_or_default().join(" ");
        cut(&redact(&format!("exec {command}")))
    } else {
        "unknown".to_owned()
    };
    Probe {
        kind: kind.to_owned(),
        target,
        // Kubernetes' default when the field is unset.
        timeout_seconds: probe
            .timeout_seconds
            .and_then(|t| u32::try_from(t).ok())
            .unwrap_or(1),
    }
}

fn port(port: &IntOrString) -> String {
    match port {
        IntOrString::Int(n) => n.to_string(),
        IntOrString::String(name) => name.clone(),
    }
}

/// The `EVENTS` most recent non-routine ones, oldest first so the model reads them as a timeline.
fn newest_events(events: &[KubeEvent]) -> Vec<Event> {
    let mut sorted: Vec<&KubeEvent> = events
        .iter()
        .filter(|event| !ROUTINE.contains(&event.reason.as_deref().unwrap_or_default()))
        .collect();
    sorted.sort_by_key(|event| seen_at(event));
    sorted[sorted.len().saturating_sub(EVENTS)..]
        .iter()
        .map(|event| Event {
            reason: event.reason.clone().unwrap_or_default(),
            count: event.count.and_then(|c| u32::try_from(c).ok()).unwrap_or(1),
            message: cut(&redact(event.message.as_deref().unwrap_or_default())),
        })
        .collect()
}

/// Core events fill different time fields depending on who emitted them: the kubelet and older
/// controllers set `lastTimestamp`, newer ones only `eventTime`.
fn seen_at(event: &KubeEvent) -> Option<Timestamp> {
    event
        .last_timestamp
        .as_ref()
        .map(|t| t.0)
        .or_else(|| event.event_time.as_ref().map(|t| t.0))
        .or_else(|| event.metadata.creation_timestamp.as_ref().map(|t| t.0))
}

/// Redaction runs on the whole text *before* trimming: a cut can split a secret
/// (`postgres://app-001:hunt…`) into a fragment the patterns no longer recognise but that still
/// leaks, and a private key spans several lines.
///
/// Lines are taken from the end, where the fatal error usually is, until `LOG_CHARS` is spent.
fn log_tail(log: &str) -> Option<String> {
    let clean = redact(log);
    let mut kept = Vec::new();
    let mut used = 0;
    for line in clean.lines().rev() {
        let line = cut(line);
        used += line.chars().count() + 1;
        if used > LOG_CHARS {
            break;
        }
        kept.push(line);
    }
    kept.reverse();
    let tail = kept.join("\n");
    (!tail.trim().is_empty()).then_some(tail)
}

/// Cuts at a char boundary: slicing a `&str` mid-character panics.
fn cut(text: &str) -> String {
    match text.char_indices().nth(LINE_CHARS) {
        Some((at, _)) => format!("{}…", &text[..at]),
        None => text.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> Timestamp {
        Timestamp::constant(1_796_286_200, 0) // 2026-12-03T08:23:20Z
    }

    fn crashloop() -> Result<Evidence, serde_json::Error> {
        let pod: Pod = serde_json::from_str(include_str!("../tests/fixtures/pod-crashloop.json"))?;
        let events: Vec<KubeEvent> =
            serde_json::from_str(include_str!("../tests/fixtures/events-crashloop.json"))?;
        Ok(evidence(&pod, "app-001", &events, Some("boom\n"), now()))
    }

    #[test]
    fn copies_the_fields_a_diagnosis_needs() -> Result<(), serde_json::Error> {
        let evidence = crashloop()?;
        assert_eq!(
            evidence.image.as_deref(),
            Some("ghcr.io/example/app-001:v0.19.0")
        );
        assert_eq!(evidence.restarts, Some(7));
        let exit = evidence
            .last_exit
            .as_ref()
            .map(|e| (e.code, e.reason.as_str(), e.finished_secs_ago));
        assert_eq!(exit, Some((1, "Error", Some(500))));
        assert_eq!(evidence.limits.cpu.as_deref(), Some("500m"));
        assert_eq!(evidence.limits.memory.as_deref(), Some("256Mi"));
        assert_eq!(evidence.ports, [3000, 9464]);
        let probes: Vec<_> = evidence
            .probes
            .iter()
            .map(|p| (p.kind.as_str(), p.timeout_seconds))
            .collect();
        assert_eq!(probes, [("liveness", 2), ("readiness", 1), ("startup", 1)]);
        assert_eq!(evidence.probes[0].target, "http-get :3000/api/health");
        assert_eq!(evidence.probes[1].target, "tcp-socket :http");
        assert_eq!(evidence.previous_log.as_deref(), Some("boom"));
        Ok(())
    }

    #[test]
    fn reason_is_the_current_state() -> Result<(), serde_json::Error> {
        let pod: Pod = serde_json::from_str(include_str!("../tests/fixtures/pod-crashloop.json"))?;
        assert_eq!(current_reason(&pod, "app-001"), "CrashLoopBackOff");
        assert_eq!(current_reason(&pod, "migrate"), "Unknown");
        Ok(())
    }

    #[test]
    fn drops_routine_events_and_keeps_a_timeline() -> Result<(), serde_json::Error> {
        let reasons: Vec<String> = crashloop()?.events.into_iter().map(|e| e.reason).collect();
        assert_eq!(reasons, ["Unhealthy", "BackOff"]);
        Ok(())
    }

    /// The fixture has a password in `env`, in an event and in a probe command.
    #[test]
    fn no_credential_reaches_the_evidence() -> Result<(), serde_json::Error> {
        let text = format!("{:?}", crashloop()?);
        for secret in ["hunter2", "Sup3r", "s3cr3t-probe", "DATABASE_URL"] {
            assert!(!text.contains(secret), "{secret} leaked: {text}");
        }
        Ok(())
    }

    #[test]
    fn log_keeps_the_newest_lines_within_budget() {
        let log: Vec<String> = (1..=100)
            .map(|n| format!("{n:03} {}", "x".repeat(46)))
            .collect();
        let Some(tail) = log_tail(&log.join("\n")) else {
            panic!("empty tail");
        };
        // 51 chars per line with its newline: 39 fit in 2,000.
        let lines: Vec<&str> = tail.lines().collect();
        assert_eq!(lines.len(), 39);
        assert!(lines[0].starts_with("062 "), "{}", lines[0]);
        assert!(lines[38].starts_with("100 "));
    }

    #[test]
    fn log_is_redacted_then_cut() {
        // Padded so a cut at LINE_CHARS lands right after `longse`: cutting first would leave
        // `postgres://app-001:longse…`, which no pattern matches.
        let line = format!(
            "{}postgres://app-001:longsecretvalue@db:5432",
            "x".repeat(LINE_CHARS - 24)
        );
        let Some(tail) = log_tail(&line) else {
            panic!("empty tail");
        };
        assert!(!tail.contains("longse"), "{tail}");
        assert!(tail.chars().count() <= LINE_CHARS + 1);
    }

    #[test]
    fn an_empty_log_is_no_evidence() {
        assert_eq!(log_tail("\n  \n"), None);
    }
}
