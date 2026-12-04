//! Dev tool: collects the evidence for one container with your kubeconfig and prints the blocks
//! the model would see. Read-only (get pod, list events, get log).
//!
//! cargo run --bin collect -- homelab app-001/app-001-79586b6c84-q7x2m [container]
//!
//! The context is required, like `kubectl --context`, so it never runs against whichever
//! cluster happens to be current.

use std::error::Error;

use k8s_openapi::jiff::Timestamp;
use kube::config::{KubeConfigOptions, Kubeconfig};
use kubsage::collect;
use kubsage::diagnosis::{self, Problem};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn Error + Send + Sync>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [context, target, rest @ ..] = args.as_slice() else {
        return Err("usage: collect <context> <namespace>/<pod> [container]".into());
    };
    let Some((namespace, pod)) = target.split_once('/') else {
        return Err("target: <namespace>/<pod>".into());
    };
    let options = KubeConfigOptions {
        context: Some(context.clone()),
        ..KubeConfigOptions::default()
    };
    let config = kube::Config::from_custom_kubeconfig(Kubeconfig::read()?, &options).await?;
    let client = kube::Client::try_from(config)?;

    let collected = collect::collect(
        &client,
        Timestamp::now(),
        namespace,
        pod,
        rest.first().map(String::as_str),
        || {},
    )
    .await?;
    let problem = Problem::Container {
        namespace: namespace.to_owned(),
        pod: pod.to_owned(),
        container: collected.container,
        reason: collected.reason,
    };
    for (n, block) in diagnosis::blocks(&problem, &collected.evidence)
        .iter()
        .enumerate()
    {
        println!("[{}] {block}\n", n + 1);
    }
    Ok(())
}
