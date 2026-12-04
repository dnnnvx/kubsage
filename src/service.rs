//! The request queue in front of the model. llama-server runs one request at a time, so one worker
//! takes jobs from a small bounded queue; when it's full, callers get `Busy` at once instead of
//! waiting behind an alert storm. The work itself (collecting, searching, asking the model) is a
//! `Backend`, so this logic is tested with a fake one.
//!
//! Each request gets a stream of events: its place in the queue, the steps actually being done,
//! then the answer. The answer is sent whole, never token by token: it must be complete before
//! `prompt` can check citations and sanitize it, and streaming raw model output to the chat would
//! post text the sanitizer never saw.

use std::future::Future;
use std::time::Duration;

use serde::Serialize;
use tokio::sync::mpsc;
use tokio::time::{Instant, timeout_at};

use crate::collect::is_dns_name;
use crate::diagnosis::Problem;

/// Queued requests (the running one not counted). Beyond this, an alert gets no diagnosis.
pub const QUEUE: usize = 8;
/// From submission, time in the queue included: past it, the answer would come too late to help.
pub const DEADLINE: Duration = Duration::from_secs(180);
pub const MAX_QUESTION_CHARS: usize = 500;
/// A request emits a handful of events; the worker never waits for a slow reader.
const EVENTS: usize = 16;

#[derive(Debug)]
pub enum Request {
    Diagnose(Problem),
    Ask(String),
}

/// One line of the response stream.
#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "event", rename_all = "kebab-case")]
pub enum Event {
    /// 1 = next in line.
    Queued {
        position: usize,
    },
    Step {
        step: Step,
    },
    Done {
        text: String,
    },
    Failed {
        reason: Failure,
    },
}

/// What the backend is doing right now. Sent only when that work starts, never made up, so a
/// step that stays on screen means that step is slow.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Step {
    #[serde(rename = "inspecting the pod and its events")]
    Inspecting,
    #[serde(rename = "reading the previous logs")]
    ReadingLogs,
    #[serde(rename = "searching the docs")]
    Searching,
    #[serde(rename = "asking the model")]
    Thinking,
}

/// Why a request that was accepted didn't get an answer. Details stay in the server log: the
/// caller (and the chat) only needs to know which kind of problem it was.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Failure {
    Timeout,
    Unavailable,
}

/// Why a request was refused before it was queued.
#[derive(Debug, PartialEq, Eq)]
pub enum Rejected {
    Busy,
    Invalid(&'static str),
}

/// Lets the backend report the step it's starting.
pub struct Progress(mpsc::Sender<Event>);

impl Progress {
    pub fn step(&self, step: Step) {
        // A full or closed channel means the caller isn't reading: not a reason to stop working.
        let _ = self.0.try_send(Event::Step { step });
    }
}

pub type BackendError = Box<dyn std::error::Error + Send + Sync>;

/// The work behind a request. `deadline` is when the caller stops waiting: an implementation
/// passes it on to blocking calls (the model's HTTP timeout) so they end by then too.
pub trait Backend: Send + Sync + 'static {
    fn diagnose(
        &self,
        problem: Problem,
        deadline: Instant,
        progress: &Progress,
    ) -> impl Future<Output = Result<String, BackendError>> + Send;

    fn ask(
        &self,
        question: String,
        deadline: Instant,
        progress: &Progress,
    ) -> impl Future<Output = Result<String, BackendError>> + Send;
}

struct Job {
    request: Request,
    deadline: Instant,
    events: mpsc::Sender<Event>,
}

#[derive(Clone)]
pub struct Service {
    jobs: mpsc::Sender<Job>,
}

impl Service {
    /// Spawns the worker on the current tokio runtime.
    pub fn start(backend: impl Backend) -> Self {
        let (jobs, queue) = mpsc::channel(QUEUE);
        tokio::spawn(worker(backend, queue));
        Self { jobs }
    }

    /// Queues the request and returns its event stream, or refuses it at once.
    pub fn submit(&self, request: Request) -> Result<mpsc::Receiver<Event>, Rejected> {
        validate(&request)?;
        let (events, stream) = mpsc::channel(EVENTS);
        // Sent before the job is queued: once queued, the worker may emit steps right away, and
        // they must not arrive before this.
        let position = self.jobs.max_capacity() - self.jobs.capacity() + 1;
        let _ = events.try_send(Event::Queued { position });
        let job = Job {
            request,
            deadline: Instant::now() + DEADLINE,
            events,
        };
        // Full, or the worker is gone: either way this request won't be served.
        self.jobs.try_send(job).map_err(|_| Rejected::Busy)?;
        Ok(stream)
    }
}

async fn worker(backend: impl Backend, mut queue: mpsc::Receiver<Job>) {
    while let Some(job) = queue.recv().await {
        // Nobody is waiting for the answer: don't spend a model call on it.
        if job.events.is_closed() {
            continue;
        }
        if Instant::now() >= job.deadline {
            let _ = job.events.try_send(Event::Failed {
                reason: Failure::Timeout,
            });
            continue;
        }
        let progress = Progress(job.events.clone());
        let work = async {
            match job.request {
                Request::Diagnose(problem) => {
                    backend.diagnose(problem, job.deadline, &progress).await
                }
                Request::Ask(question) => backend.ask(question, job.deadline, &progress).await,
            }
        };
        let event = match timeout_at(job.deadline, work).await {
            Ok(Ok(text)) => Event::Done { text },
            Ok(Err(err)) => {
                // The error text comes from our code and the APIs (names, status codes), not from
                // logs or answers, so it's safe to log.
                eprintln!("backend error: {err}");
                Event::Failed {
                    reason: Failure::Unavailable,
                }
            }
            Err(_) => Event::Failed {
                reason: Failure::Timeout,
            },
        };
        let _ = job.events.try_send(event);
    }
}

/// Checked before queueing, so a bad request never takes a slot. Sizes of free text (alert
/// messages) are bounded by the HTTP body limit.
fn validate(request: &Request) -> Result<(), Rejected> {
    let names: Vec<&str> = match request {
        Request::Ask(question) => {
            let question = question.trim();
            if question.is_empty() {
                return Err(Rejected::Invalid("empty question"));
            }
            if question.chars().count() > MAX_QUESTION_CHARS {
                return Err(Rejected::Invalid("question too long"));
            }
            return Ok(());
        }
        Request::Diagnose(Problem::Container {
            namespace,
            pod,
            container,
            ..
        }) => vec![namespace, pod, container],
        Request::Diagnose(Problem::PolicyReport { namespace, .. }) => vec![namespace],
        Request::Diagnose(Problem::CiliumPolicy {
            namespace, name, ..
        }) => namespace
            .iter()
            .map(String::as_str)
            .chain([name.as_str()])
            .collect(),
        Request::Diagnose(Problem::FluxKustomization {
            namespace, name, ..
        }) => vec![namespace, name],
    };
    if names.iter().all(|name| is_dns_name(name)) {
        Ok(())
    } else {
        Err(Rejected::Invalid("invalid Kubernetes name"))
    }
}

/// A backend that takes `delay` per request and counts its calls, for the queue and HTTP tests.
#[cfg(test)]
pub(crate) mod fake {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use tokio::time::Instant;

    use super::{Backend, BackendError, Progress, Step};
    use crate::diagnosis::Problem;

    /// Takes `delay` per request and counts its calls.
    #[derive(Clone)]
    pub(crate) struct Fake {
        pub(crate) delay: Duration,
        pub(crate) fail: bool,
        pub(crate) calls: Arc<AtomicUsize>,
    }

    impl Fake {
        pub(crate) fn new(delay: Duration) -> Self {
            Self {
                delay,
                fail: false,
                calls: Arc::default(),
            }
        }

        async fn run(&self, progress: &Progress, step: Step) -> Result<String, BackendError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            progress.step(step);
            tokio::time::sleep(self.delay).await;
            if self.fail {
                Err("llama-server down".into())
            } else {
                Ok("the answer [1]".to_owned())
            }
        }
    }

    impl Backend for Fake {
        async fn diagnose(
            &self,
            _: Problem,
            _: Instant,
            progress: &Progress,
        ) -> Result<String, BackendError> {
            self.run(progress, Step::Inspecting).await
        }

        async fn ask(
            &self,
            _: String,
            _: Instant,
            progress: &Progress,
        ) -> Result<String, BackendError> {
            self.run(progress, Step::Searching).await
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::Ordering;

    use super::fake::Fake;
    use super::*;

    fn ask(text: &str) -> Request {
        Request::Ask(text.to_owned())
    }

    async fn drain(mut stream: mpsc::Receiver<Event>) -> Vec<Event> {
        let mut events = Vec::new();
        while let Some(event) = stream.recv().await {
            events.push(event);
        }
        events
    }

    #[tokio::test(start_paused = true)]
    async fn streams_steps_then_the_answer() -> Result<(), Rejected> {
        let service = Service::start(Fake::new(Duration::from_secs(5)));
        let events = drain(service.submit(ask("what is rustfs?"))?).await;
        assert_eq!(
            events,
            [
                Event::Queued { position: 1 },
                Event::Step {
                    step: Step::Searching
                },
                Event::Done {
                    text: "the answer [1]".to_owned()
                },
            ]
        );
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn refuses_when_the_queue_is_full() -> Result<(), Rejected> {
        let service = Service::start(Fake::new(Duration::from_secs(60)));
        let _running = service.submit(ask("first"))?;
        // Let the worker take the first job, so the queue holds exactly the next ones.
        tokio::time::sleep(Duration::from_millis(1)).await;
        let mut waiting = Vec::new();
        for n in 1..=QUEUE {
            let mut stream = service.submit(ask("waiting"))?;
            assert_eq!(stream.recv().await, Some(Event::Queued { position: n }));
            waiting.push(stream);
        }
        assert_eq!(
            service.submit(ask("one too many")).err(),
            Some(Rejected::Busy)
        );
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn times_out_without_calling_the_backend_for_expired_jobs() -> Result<(), Rejected> {
        let fake = Fake::new(DEADLINE + Duration::from_secs(20));
        let service = Service::start(fake.clone());
        let first = service.submit(ask("slow"))?;
        let second = service.submit(ask("waits past its deadline"))?;
        assert_eq!(
            drain(first).await.last(),
            Some(&Event::Failed {
                reason: Failure::Timeout
            })
        );
        assert_eq!(
            drain(second).await,
            [
                Event::Queued { position: 2 },
                Event::Failed {
                    reason: Failure::Timeout
                }
            ]
        );
        assert_eq!(fake.calls.load(Ordering::SeqCst), 1);
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn skips_jobs_whose_caller_left() -> Result<(), Rejected> {
        let fake = Fake::new(Duration::from_secs(10));
        let service = Service::start(fake.clone());
        let first = service.submit(ask("kept"))?;
        drop(service.submit(ask("abandoned"))?);
        let last = service.submit(ask("kept too"))?;
        drain(first).await;
        drain(last).await;
        assert_eq!(fake.calls.load(Ordering::SeqCst), 2);
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn a_backend_error_is_reported_without_details() -> Result<(), Rejected> {
        let fake = Fake {
            fail: true,
            ..Fake::new(Duration::from_secs(1))
        };
        let events = drain(Service::start(fake).submit(ask("q"))?).await;
        assert_eq!(
            events.last(),
            Some(&Event::Failed {
                reason: Failure::Unavailable
            })
        );
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn rejects_invalid_requests_before_queueing() -> Result<(), Rejected> {
        let fake = Fake::new(Duration::from_secs(1));
        let service = Service::start(fake.clone());
        let container = |pod: &str| {
            Request::Diagnose(Problem::Container {
                namespace: "app-001".to_owned(),
                pod: pod.to_owned(),
                container: "app".to_owned(),
                reason: "CrashLoopBackOff".to_owned(),
            })
        };
        for (request, why) in [
            (ask("   "), "empty question"),
            (
                ask(&"x".repeat(MAX_QUESTION_CHARS + 1)),
                "question too long",
            ),
            (
                container("a,involvedObject.kind=Node"),
                "invalid Kubernetes name",
            ),
        ] {
            assert_eq!(service.submit(request).err(), Some(Rejected::Invalid(why)));
        }
        // Kept: a dropped stream means the caller left, and the job would be skipped.
        let _valid = service.submit(container("app-001-79586b6c84-q7x2m"))?;
        tokio::time::sleep(Duration::from_secs(5)).await;
        assert_eq!(fake.calls.load(Ordering::SeqCst), 1);
        Ok(())
    }

    #[test]
    fn events_are_one_json_object_per_line() -> Result<(), serde_json::Error> {
        let lines = [
            Event::Queued { position: 2 },
            Event::Step {
                step: Step::ReadingLogs,
            },
            Event::Done {
                text: "ok".to_owned(),
            },
            Event::Failed {
                reason: Failure::Timeout,
            },
        ]
        .iter()
        .map(serde_json::to_string)
        .collect::<Result<Vec<_>, _>>()?;
        assert_eq!(
            lines,
            [
                r#"{"event":"queued","position":2}"#,
                r#"{"event":"step","step":"reading the previous logs"}"#,
                r#"{"event":"done","text":"ok"}"#,
                r#"{"event":"failed","reason":"timeout"}"#,
            ]
        );
        Ok(())
    }
}
