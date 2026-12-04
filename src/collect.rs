//! Fetches what `evidence` needs from the Kubernetes API: the pod, its events and the previous
//! container's log. Kept thin so the logic stays in pure, tested code.
//!
//! RBAC, cluster-wide, exactly the calls below: `get` on `pods` and `pods/log`, `list` on `events`.
//! Add a rule only with the code that needs it: every resource granted is readable in full by a
//! compromised kubsage, fields included.

use k8s_openapi::api::core::v1::{Event, Pod};
use k8s_openapi::jiff::Timestamp;
use kube::Api;
use kube::api::{ListParams, LogParams};

use crate::diagnosis::Evidence;
use crate::evidence;

/// What was collected about one container.
#[derive(Debug)]
pub struct Collected {
    pub container: String,
    /// The container's state right now (`CrashLoopBackOff`, `OOMKilled`, `Running`, …).
    pub reason: String,
    pub evidence: Evidence,
}

type Error = Box<dyn std::error::Error + Send + Sync>;

/// `container` defaults to the pod's first container. `before_log` runs just before the log is
/// fetched, so the caller can report that step when it really starts.
pub async fn collect(
    client: &kube::Client,
    now: Timestamp,
    namespace: &str,
    pod_name: &str,
    container: Option<&str>,
    before_log: impl FnOnce(),
) -> Result<Collected, Error> {
    // The names end up in a field selector below: a `,` or `=` in them would add selectors of
    // the caller's choice. Later they come from kubbot's alert, so they're checked here.
    for name in [namespace, pod_name].into_iter().chain(container) {
        if !is_dns_name(name) {
            return Err(format!("invalid name {name:?}").into());
        }
    }
    let pods: Api<Pod> = Api::namespaced(client.clone(), namespace);
    let pod = pods.get(pod_name).await?;
    let containers = pod
        .spec
        .as_ref()
        .map(|s| s.containers.as_slice())
        .unwrap_or_default();
    let container = match container {
        Some(name) => containers.iter().find(|c| c.name == name),
        None => containers.first(),
    }
    .map(|c| c.name.clone())
    .ok_or_else(|| format!("pod has no container {:?}", container.unwrap_or_default()))?;

    let events: Api<Event> = Api::namespaced(client.clone(), namespace);
    let selector = format!("involvedObject.kind=Pod,involvedObject.name={pod_name}");
    let events = events
        .list(&ListParams::default().fields(&selector))
        .await?;

    before_log();
    let log = previous_log(&pods, pod_name, &container).await?;
    Ok(Collected {
        reason: evidence::current_reason(&pod, &container),
        evidence: evidence::evidence(&pod, &container, &events.items, log.as_deref(), now),
        container,
    })
}

/// `None` when there's no previous container (it never restarted): the API answers 400.
async fn previous_log(
    pods: &Api<Pod>,
    pod_name: &str,
    container: &str,
) -> Result<Option<String>, kube::Error> {
    let params = LogParams {
        container: Some(container.to_owned()),
        previous: true,
        // Limited server-side, so a pod logging megabytes per second can't make us download
        // them. `evidence` then keeps what fits its character budget, from the end.
        // `limitBytes` counts from the *start* of the tail, so a tight value would drop the last
        // lines, the ones that matter: it's only a cap against absurdly long lines.
        tail_lines: Some(100),
        limit_bytes: Some(256 * 1024),
        ..LogParams::default()
    };
    match pods.logs(pod_name, &params).await {
        Ok(log) => Ok(Some(log)),
        Err(kube::Error::Api(status)) if status.code == 400 => Ok(None),
        Err(err) => Err(err),
    }
}

/// Lowercase letters, digits, `-` and `.`, as Kubernetes allows in these names.
pub(crate) fn is_dns_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 253
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'.')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_names_that_would_change_the_selector() {
        assert!(is_dns_name("app-001-79586b6c84-q7x2m"));
        for name in ["", "a,involvedObject.kind=Node", "a=b", "App-001", "a b"] {
            assert!(!is_dns_name(name), "{name:?}");
        }
    }
}
