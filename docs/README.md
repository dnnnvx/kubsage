# kubsage

Explains homelab alerts from the cluster's own evidence, and answers questions about the docs, with a small language model that runs in the cluster.

- [Architecture](architecture.md): the path from an alert to an answer, and why each step is code or model.
- [API](api.md): the HTTP endpoints, their requests and the progress events they stream.
- [Security](security.md): what kubsage can read, what never reaches the model, and why the model's answer isn't trusted.
- [Evaluation](evaluation.md): how answer quality is measured, and what a small model taught us.
- [Deployment](deployment.md): configuration, the image, and how it runs in the cluster.
- [Debugging](debugging.md): log lines and failures, their causes and fixes.
