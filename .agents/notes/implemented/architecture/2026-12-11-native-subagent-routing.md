# Agent Note: Native subagent routing through the shared tree

Status: implemented

## Problem

Standard and PTC need the same named subagent tree and durable next-step messaging. The original direct-parent delivery relies on the immediate parent being active and offers a FIFO turn. Team coordination needs same-tree delivery even when the recipient is a deeper child whose creator is offline.

## Decision

The [native subagent runtime](../../../../apps/desktop-rust/src/rust_host_subagent_runtime.rs) resolves model names and historical Session IDs through the publicly reachable catalog. The root is `lead`. A child descriptor may record one sibling-unique name. The Host reserves the name through worker establishment and uses the durable creator catalog for subsequent reservations. The live root owns capacity. `Header.parentSession` retains the creation relationship and the settlement destination.

A future descriptor version produces an `unsupported` catalog row. Its parent link still allows traversal to readable descendants, with Session IDs as fallback names. Routing a diagnostic ID passes through the normal child validator. The [routing fixture](../../../../apps/desktop-rust/tests/fixtures/rust-host-subagent-routing.rs) checks rejected delivery and history access and verifies that both source transcripts stay unchanged.

Named delivery verifies the exact sender activity while holding the Host's disk lock. The same lock covers inbox admission and checks on the live root and target. The admitted input retains the sender's Session ID and the model-visible sender name. The `agent-message` source grants no direct-human authority. Cold delivery activates the recipient and preserves the model saved in its transcript. Private Workflow branches are absent from the public catalog.

Every native preset uses the same Host runtime. Its Agent composition determines how to present the tool registrations. Authored configurations can enable interruption. Legacy `list_agents` companion declarations select the same list registration as the shared control declaration. The built-in compositions leave the model interrupt tool disabled. The parent-owned Web controls use their existing interface.

The [wait tool](../../../../apps/desktop-rust/src/rust_host_subagent_wait.rs) subscribes to durable inbox changes before inspecting the next-step lane. It tracks reported input IDs for the calling tool invocation so repeated waits inside `run_code` can wait for a new input before the program returns. Cancellation and replacement of the exact calling activity end the wait.

## Alternatives considered

**Use an independent Team roster and inbox.** Two owners could disagree about whether an agent is addressable or a message was delivered.

**Resume the creator before delivering to a deeper agent.** That would start an unneeded activation and spend capacity without admitting any input to the creator.

## Consequences

Named delegation uses a shared limit of eight occupied slots unless the profile sets another limit. A profile can also configure a cumulative creation cap. Historical unnamed descriptors remain readable and use Session IDs when a path cannot be formed. Explicit legacy delegate and send arguments preserve their prior foreground and FIFO behavior. Team tasks and the Team UI require their own ports. Cold restart does not recreate a settlement notice the prior process never admitted.

## Verification

The [routing fixtures](../../../../apps/desktop-rust/tests/fixtures/rust-host-subagent-routing.rs) exercise nested paths, public discovery, cold delivery and Workflow privacy through real model calls. The [wait fixtures](../../../../apps/desktop-rust/tests/fixtures/rust-host-subagent-wait.rs) exercise same-call input deduplication in PTC, timeout validation and cancellation. The [parity task](../../../tasks/rust-core-plugin-parity.md) records the executed checks and remaining comparisons. The [DeepSeek control package](https://github.com/deepseek-ai/deepseek-harness/blob/da0d9842537f4ce472691d53ad9467eaa5a0b0a8/packages/subagent/tool-subagent-control/README.md) defines the reference behavior.
