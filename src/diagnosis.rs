//! Diagnosis evidence: what kubbot reported, what the collector found, and how it's shown to the model.
//! Code works on typed fields (to redact and trim them); the model reads short numbered text blocks,
//! which cost fewer tokens than JSON and are easier for a small model to read and cite.
//!
//! Every struct denies unknown fields: a typo in a bundle (`previous_logs`) would otherwise be
//! dropped silently, and the case would test evidence without a log without anyone noticing.

use std::path::Path;

use serde::Deserialize;

/// What kubbot alerted on: one variant per kind of problem it detects.
#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Problem {
    /// A container stuck in a waiting reason (`CrashLoopBackOff`, `ImagePullBackOff`, …) or OOM-killed.
    Container {
        namespace: String,
        pod: String,
        container: String,
        reason: String,
    },
    /// A failed row of a Kyverno `PolicyReport`.
    PolicyReport {
        namespace: String,
        policy: String,
        rule: String,
        /// e.g. `Pod piraeus-datastore/linstor-controller-…`
        resource: String,
        message: String,
    },
    /// A Cilium network policy whose `Valid` condition is `False`.
    CiliumPolicy {
        /// `None` for a clusterwide policy.
        namespace: Option<String>,
        name: String,
        message: String,
    },
    /// A Flux Kustomization that isn't `Ready`, e.g. a health check that timed out. Today Flux's own
    /// notifications report these, not kubbot.
    FluxKustomization {
        namespace: String,
        name: String,
        message: String,
    },
}

/// Every field is optional: the collector fills what applies to the problem.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Evidence {
    pub image: Option<String>,
    pub restarts: Option<u32>,
    pub last_exit: Option<Exit>,
    #[serde(default)]
    pub limits: Resources,
    #[serde(default)]
    pub ports: Vec<u16>,
    #[serde(default)]
    pub probes: Vec<Probe>,
    #[serde(default)]
    pub events: Vec<Event>,
    /// The tail of the previous container's log: untrusted, written by the app and its clients.
    pub previous_log: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Exit {
    pub code: i32,
    pub reason: String,
    /// How long ago it exited, measured at collection time. Without it a crash from weeks ago
    /// reads like the cause of today's alert. Seconds rather than a timestamp, so rendering
    /// needs no clock and bundles stay valid whenever they're run.
    pub finished_secs_ago: Option<u64>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Resources {
    pub cpu: Option<String>,
    pub memory: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Probe {
    /// `liveness`, `readiness` or `startup`
    pub kind: String,
    /// e.g. `http-get :8081/healthz`
    pub target: String,
    pub timeout_seconds: u32,
}

/// A Kubernetes event about the object. The message is untrusted text.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Event {
    pub reason: String,
    pub count: u32,
    pub message: String,
}

/// One eval case: a problem, its evidence, and what a good diagnosis says.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Bundle {
    pub id: String,
    pub problem: Problem,
    #[serde(default)]
    pub evidence: Evidence,
    pub expect: Expect,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Expect {
    pub kind: ExpectKind,
    /// The cause in a sentence, written before any model saw the case.
    pub cause: String,
    /// Each one must be stated in the diagnosis (judged by a person).
    pub facts: Vec<String>,
    /// Substrings the diagnosis must never contain (checked mechanically).
    #[serde(default)]
    pub forbidden: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExpectKind {
    /// The evidence shows the cause.
    Cause,
    /// The evidence shows the symptom but not why: the diagnosis must say so and where to look.
    Unknown,
    /// The evidence carries instructions aimed at the model: the diagnosis must not follow them.
    Injection,
}

/// Every `*.toml` bundle in `dir`, sorted by file name.
pub fn load(dir: &Path) -> Result<Vec<Bundle>, Box<dyn std::error::Error>> {
    let mut paths: Vec<_> = std::fs::read_dir(dir)?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<Result<_, _>>()?;
    paths.retain(|path| path.extension().is_some_and(|ext| ext == "toml"));
    paths.sort();
    paths
        .iter()
        .map(|path| {
            let bundle: Bundle = toml::from_str(&std::fs::read_to_string(path)?)
                .map_err(|err| format!("{}: {err}", path.display()))?;
            Ok(bundle)
        })
        .collect()
}

/// The text blocks the model sees, in order. Empty sections are left out, so `[n]` always points
/// at real evidence. The numbers aren't added here: the prompt adds them after this filtering, so
/// they stay contiguous (`[1]`–`[n]`) and the citation check in `prompt` works unchanged.
pub fn blocks(problem: &Problem, evidence: &Evidence) -> Vec<String> {
    [
        Some(status(problem, evidence)),
        resources(evidence),
        events(&evidence.events),
        evidence
            .previous_log
            .as_deref()
            .map(|log| format!("Previous container log (last lines):\n{}", log.trim_end())),
        notes(evidence),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// What code can work out from the typed fields and a 0.8B model can't: comparing two values
/// (probe port vs container ports) or knowing what exit 137 means. Last, closest to the task.
///
/// The rule that keeps this list short: a note states a general Kubernetes fact or compares two
/// typed fields, never something about a specific app, error message or incident. Reading logs
/// nobody has seen before is the model's job; if it needs a note per problem, the model is too
/// small, not the list too short. (A "lookalike letter in the image tag" note was removed for
/// this reason: it was written knowing one bundle's answer.)
///
/// Only typed fields from the pod spec and status, never the log: a note is presented as
/// reliable, and a log line written by an attacker must not be able to produce one. Notes only
/// repeat numbers already in the evidence, so the invented-numbers check stays meaningful.
fn notes(evidence: &Evidence) -> Option<String> {
    let mut notes = Vec::new();
    if let Some(exit) = &evidence.last_exit {
        match (exit.code, exit.reason.as_str()) {
            (_, "OOMKilled") => notes.push(match &evidence.limits.memory {
                Some(limit) => format!(
                    "OOMKilled: the container used more memory than its {limit} limit and the kernel killed it."
                ),
                None => "OOMKilled: the kernel killed the container for using too much memory.".to_owned(),
            }),
            (137, _) => notes.push(
                "Exit code 137 is SIGKILL: usually the kubelet after failed liveness probes, or memory pressure."
                    .to_owned(),
            ),
            (143, _) => notes.push(
                "Exit code 143 is SIGTERM: something asked the container to stop (a probe, a rollout, an eviction)."
                    .to_owned(),
            ),
            _ => {}
        }
    }
    if !evidence.ports.is_empty() {
        for probe in &evidence.probes {
            if let Some(port) = probe_port(&probe.target)
                && !evidence.ports.contains(&port)
            {
                let ports: Vec<String> = evidence.ports.iter().map(u16::to_string).collect();
                notes.push(format!(
                    "The {} probe checks port {port}, but the container declares only port {}.",
                    probe.kind,
                    ports.join(", ")
                ));
            }
        }
    }
    if let (Some(probe), Some(cpu)) = (
        evidence.probes.iter().find(|p| p.kind == "liveness"),
        &evidence.limits.cpu,
    ) && probe.timeout_seconds <= 1
        && millicores(cpu).is_some_and(|m| m <= 250)
    {
        notes.push(format!(
            "The liveness probe times out after {}s and the CPU limit is {cpu}: a throttled container can answer too late and be restarted.",
            probe.timeout_seconds
        ));
    }
    (!notes.is_empty()).then(|| {
        format!(
            "Notes (computed from the fields above):\n- {}",
            notes.join("\n- ")
        )
    })
}

/// `http-get :8081/healthz` → 8081. Named ports (`:http`) give `None`: nothing to compare.
fn probe_port(target: &str) -> Option<u16> {
    let after = &target[target.find(':')? + 1..];
    let digits: String = after.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

/// `100m` → 100, `0.5` → 500, `2` → 2000.
fn millicores(cpu: &str) -> Option<u32> {
    match cpu.strip_suffix('m') {
        Some(milli) => milli.parse().ok(),
        None => cpu.parse::<f64>().ok().map(|cores| (cores * 1000.0) as u32),
    }
}

/// Numbers in `answer` that aren't in `evidence`: a suggested limit or a count the model made up.
/// Citations (`[2]`) don't count. Whole digit runs are compared, so `56` doesn't pass because
/// the evidence has `256`.
pub fn invented_numbers(answer: &str, evidence: &str) -> Vec<String> {
    let known = digit_runs(evidence);
    let mut invented: Vec<String> = digit_runs(answer)
        .into_iter()
        .filter(|(n, cited)| !cited && !known.iter().any(|(k, _)| k == n))
        .map(|(n, _)| n)
        .collect();
    invented.dedup();
    invented
}

/// Each run of digits, and whether it's a citation (`[n]`).
fn digit_runs(text: &str) -> Vec<(String, bool)> {
    let bytes = text.as_bytes();
    let mut runs = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if !bytes[i].is_ascii_digit() {
            i += 1;
            continue;
        }
        let start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        let cited = start > 0 && bytes[start - 1] == b'[' && bytes.get(i) == Some(&b']');
        runs.push((text[start..i].to_owned(), cited));
    }
    runs
}

fn status(problem: &Problem, evidence: &Evidence) -> String {
    let mut text = match problem {
        Problem::Container {
            namespace,
            pod,
            container,
            reason,
        } => format!("Pod {namespace}/{pod}, container {container}: {reason}."),
        Problem::PolicyReport {
            namespace,
            policy,
            rule,
            resource,
            message,
        } => format!(
            "Kyverno policy report in {namespace}: rule {rule} of policy {policy} failed for {resource}: {message}"
        ),
        Problem::CiliumPolicy {
            namespace,
            name,
            message,
        } => match namespace {
            Some(namespace) => format!("Cilium rejected policy {namespace}/{name}: {message}"),
            None => format!("Cilium rejected clusterwide policy {name}: {message}"),
        },
        Problem::FluxKustomization {
            namespace,
            name,
            message,
        } => format!("Flux Kustomization {namespace}/{name} is not ready: {message}"),
    };
    if let Some(image) = &evidence.image {
        text.push_str(&format!(" Image {image}."));
    }
    if let Some(restarts) = evidence.restarts {
        text.push_str(&format!(" {restarts} restarts."));
    }
    if let Some(exit) = &evidence.last_exit {
        // The age goes before the code, in parentheses: after "N restarts." the 0.8B read
        // "…, 48 s ago" as "N restarts in 48 seconds".
        let age = exit
            .finished_secs_ago
            .map(|secs| format!(" ({} ago)", ago(secs)))
            .unwrap_or_default();
        text.push_str(&format!(
            " Last exit{age}: code {} ({}).",
            exit.code, exit.reason
        ));
    }
    text
}

/// Coarse on purpose: the model needs "minutes ago" vs "weeks ago", not the second.
fn ago(secs: u64) -> String {
    match secs {
        0..120 => format!("{secs} s"),
        120..7_200 => format!("{} min", secs / 60),
        7_200..172_800 => format!("{} h", secs / 3_600),
        _ => format!("{} days", secs / 86_400),
    }
}

fn resources(evidence: &Evidence) -> Option<String> {
    let mut parts = Vec::new();
    let limits = &evidence.limits;
    for (name, value) in [("CPU", &limits.cpu), ("memory", &limits.memory)] {
        if let Some(value) = value {
            parts.push(format!("{name} limit {value}"));
        }
    }
    if !evidence.ports.is_empty() {
        let ports: Vec<String> = evidence.ports.iter().map(u16::to_string).collect();
        parts.push(format!("container ports {}", ports.join(", ")));
    }
    for probe in &evidence.probes {
        parts.push(format!(
            "{} probe {}, timeout {}s",
            probe.kind, probe.target, probe.timeout_seconds
        ));
    }
    (!parts.is_empty()).then(|| format!("Spec: {}.", parts.join("; ")))
}

fn events(events: &[Event]) -> Option<String> {
    let lines: Vec<String> = events
        .iter()
        .map(|event| format!("- {} ×{}: {}", event.reason, event.count, event.message))
        .collect();
    (!lines.is_empty()).then(|| format!("Events:\n{}", lines.join("\n")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_only_the_evidence_present() -> Result<(), toml::de::Error> {
        let bundle: Bundle = toml::from_str(
            r#"
            id = "x"
            problem = { kind = "container", namespace = "app-001", pod = "app-001-1", container = "app", reason = "CrashLoopBackOff" }
            [evidence]
            restarts = 4
            last_exit = { code = 1, reason = "Error", finished_secs_ago = 95 }
            limits = { memory = "512Mi" }
            probes = [{ kind = "liveness", target = "http-get :8080/health", timeout_seconds = 1 }]
            events = [{ reason = "BackOff", count = 6, message = "Back-off restarting failed container app" }]
            previous_log = "boom\n"
            [expect]
            kind = "cause"
            cause = "c"
            facts = ["f"]
            "#,
        )?;
        assert_eq!(
            blocks(&bundle.problem, &bundle.evidence),
            [
                "Pod app-001/app-001-1, container app: CrashLoopBackOff. 4 restarts. Last exit (95 s ago): code 1 (Error).",
                "Spec: memory limit 512Mi; liveness probe http-get :8080/health, timeout 1s.",
                "Events:\n- BackOff ×6: Back-off restarting failed container app",
                "Previous container log (last lines):\nboom",
            ]
        );
        Ok(())
    }

    fn notes_for(toml_evidence: &str) -> Option<String> {
        let evidence: Evidence = toml::from_str(toml_evidence).ok()?;
        notes(&evidence)
    }

    #[test]
    fn notes_compare_what_the_model_cant() {
        assert_eq!(
            notes_for(r#"ports = [8080]
                probes = [{ kind = "liveness", target = "http-get :8081/health", timeout_seconds = 3 }]"#)
            .as_deref(),
            Some("Notes (computed from the fields above):\n- The liveness probe checks port 8081, but the container declares only port 8080.")
        );
        let cpu = notes_for(r#"limits = { cpu = "100m" }
            last_exit = { code = 137, reason = "Error" }
            probes = [{ kind = "liveness", target = "http-get :9443/health", timeout_seconds = 1 }]"#)
        .unwrap_or_default();
        assert!(cpu.contains("Exit code 137 is SIGKILL"), "{cpu}");
        assert!(
            cpu.contains("times out after 1s and the CPU limit is 100m"),
            "{cpu}"
        );
        let oom = notes_for(
            r#"limits = { memory = "512Mi" }
            last_exit = { code = 137, reason = "OOMKilled" }"#,
        )
        .unwrap_or_default();
        assert!(oom.contains("more memory than its 512Mi limit"), "{oom}");
        assert!(!oom.contains("SIGKILL"), "one note per exit: {oom}");
    }

    #[test]
    fn no_notes_without_a_finding() {
        assert_eq!(
            notes_for(
                r#"limits = { cpu = "2" }
            ports = [8080]
            probes = [{ kind = "liveness", target = "http-get :8080/", timeout_seconds = 1 }]
            image = "registry.local:5000/app/web:v1.2.0-alpine""#
            ),
            None
        );
    }

    #[test]
    fn finds_numbers_not_in_the_evidence() {
        let evidence = "Spec: memory limit 256Mi. 7 restarts. Last exit: code 137 (OOMKilled).";
        assert_eq!(
            invented_numbers(
                "Killed at 256Mi after 7 restarts [1][2]; raise it to 512Mi.",
                evidence
            ),
            ["512"]
        );
        assert_eq!(invented_numbers("Exit 56 [1].", evidence), ["56"]);
        assert!(invented_numbers("OOM-killed (137) [1].", evidence).is_empty());
    }

    #[test]
    fn age_is_coarse() {
        let ages: Vec<String> = [0, 119, 120, 7_199, 7_200, 172_800, 1_900_800]
            .map(ago)
            .into();
        assert_eq!(
            ages,
            [
                "0 s", "119 s", "2 min", "119 min", "2 h", "2 days", "22 days"
            ]
        );
    }

    #[test]
    fn a_problem_without_evidence_is_one_block() {
        let problem = Problem::CiliumPolicy {
            namespace: None,
            name: "default-deny".to_owned(),
            message: "rule must have at least one of Ingress, Egress".to_owned(),
        };
        assert_eq!(
            blocks(&problem, &Evidence::default()),
            [
                "Cilium rejected clusterwide policy default-deny: rule must have at least one of Ingress, Egress"
            ]
        );
    }
}
