# Agent Note: Native Workflow child orchestration

Status: implemented

## Problem

The Standard preset requires a script that can start several managed children before any one child returns. Native Code Mode sends and completes one request at a time. Workflow also needs a durable parent transcript and a caller-owned result that leaves child messages outside the parent model context.

## Decision

The [native Workflow contract](../../../../apps/desktop-rust/src/rust_host_workflow_contract.rs) owns the tool and engine settings. Only the built-in Standard preset admits the tool by default. An explicit authored composition can register it with a declared child provider.

The [QuickJS worker](../../../../apps/desktop-rust/src/rust_host_workflow_worker.rs) validates syntax before the Host records a run or admits its background job. Its [guest helpers](../../../../apps/desktop-rust/src/rust_host_workflow_bootstrap.js) issue correlated requests and can settle them out of order. Parallel thunks preserve input order. Pipeline stages advance independently for each item. The concurrency slot lasts through child disposal.

The [Host broker](../../../../apps/desktop-rust/src/rust_host_workflow_runtime.rs) uses existing agent admission, quota, policy and cancellation. It captures the owning session's directory and standing permissions at start. Workflow children remain eligible to own their own durable transcript. Caller-owned children omit ordinary parent settlement notices and the generic subagent catalog entry. A structured child gets a scoped output tool and concludes after its successful durable result.

Top-level calls write the four [Workflow lifecycle records](../../../../apps/desktop-rust/src/rust_host_workflow_projection.rs). Agent starts and endings correlate by sequence and child ID. The run end follows process and child cleanup. The recorder retains its valid prefix if appending fails. Nested tool calls keep this lifecycle out of the parent log.

Background runs use the existing [job registry](../../../../apps/desktop-rust/src/rust_host_jobs.rs). Phase changes update the job roster and the progress ring holds bounded observation text independently from the consuming final result. Job cancellation drains the owned children before settlement.

## Alternatives considered

**Send each child through ordinary Code Mode.** The sequential broker would wait for earlier children before dispatching later ones, changing parallel and pipeline behavior.

**Publish each child's result to the parent inbox.** The script owns child outputs and decides what to return. Inbox notices would add intermediate results to the parent model's next request.

## Consequences

The guest has no filesystem, network, timer or Node APIs. Workflow delegates external work to managed agent tools under the captured policy. The packaged job roster shows the phase. DeepSeek's expandable follow stream and Session panel job controls still require their own port.

## Verification

The [HTTP fixtures](../../../../apps/desktop-rust/tests/fixtures/rust-host-workflow.rs) exercise the assembled tool and worker with a loopback model. The [migration task](../../../tasks/rust-core-plugin-parity.md) records the executed release and browser checks.
