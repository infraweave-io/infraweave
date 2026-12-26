# Deployment flow

From claim to runner to result, and how to change it. Plan, apply and destroy take the same path.

```mermaid
sequenceDiagram
    actor User
    participant API as internal-api
    participant DB as Records
    participant Runner
    User->>API: claim or deployment, with a command
    API->>API: check access, check the claim
    API->>DB: is a job already running?
    API->>Runner: start
    API->>DB: status "requested", with the variables
    API-->>User: job id
    Runner->>DB: read the variables, status "initiated"
    Runner->>Runner: init, validate, plan, policies
    Runner->>Runner: apply or destroy
    Runner->>DB: outputs, change record, final status
    User->>API: read status, logs and result
```

## Who does what

- **internal-api decides if a run may start**: access, a valid claim, and no other job running for the deployment. It answers 409 if there is one. It starts the runner and returns the job id without waiting.
- **The runner does the work and reports it.** It stops an apply if a dependency isn't successful, and a destroy if something depends on the deployment.
- **The records are how they talk.** The API and the runner never call each other after the start, and clients read progress through the API.
- **The [reconciler](reconciler.md) takes the same path** for scheduled drift checks: a plan that only refreshes, or an apply when the deployment has `autoRemediate`.

## Where to put a change

| You want to | Do it in |
|---|---|
| Refuse a run before it starts | internal-api, so the user gets the answer at once |
| Check the claim against the module | The shared layer, so every client gets the same check |
| Check what a run would change | A policy on the plan, in the runner |
| Add a step to a run | The runner, see below |
| Show more about a run | The deployment's record, or an event if it is about progress |

## Add a step to the runner

1. Add it to `terraform_flow` in `terraform_runner/src/runner.rs`. Put checks before apply, so nothing has changed if they fail.
2. If it can fail, give it its own status in `defs/src/deployment.rs`, and add that to `is_final` and `is_failure`. The user then sees which step failed.
3. Return an error instead of calling `panic!` or `exit`. The runner then still writes a final status.
4. If it records what changed, let it run when apply fails too.

## Pass data to the runner

Pass what identifies the run at start. Put everything else in the deployment's record, and let the runner read it from there. Variables can be too large to pass at start, and can hold secrets, so keep them out of logs too.

## Where it is stored

| What | Where |
|---|---|
| Status, variables, outputs and resources | The deployment's record. Each plan has a record of its own |
| Progress | Events, one per status change |
| What a run changed | Change records |
| OpenTofu state | The state storage in central |
| Logs | The runner's logs, in the project |
