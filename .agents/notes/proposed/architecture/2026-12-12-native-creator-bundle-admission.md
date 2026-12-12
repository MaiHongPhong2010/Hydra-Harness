# Agent Note: Admit generated Creator bundles through the Host

Status: proposed

## Problem

DeepSeek's creation card launches a dedicated Creator child and installs a generated package into the owner profile. The generated patch adds rows owned by its reserved package. The current Rust Creator entry prepares a draft using the Cordis preset. Rust's native bundle store manages MCP and WASM contributions and has no equivalent generated page installation lifecycle. [DeepSeek creation validation](https://github.com/deepseek-ai/deepseek-harness/blob/741a7ae1a55f760398cf93ae3fd9dbd97cb07e90/packages/extensions/creation-recommendations/src/generated-bundle.ts)

## Proposal

Validate package identity and insert-only rows separately from entry resolution, file verification and installation. The Host reserves the package name and working root before spawning Creator. Creator receives the selected placement, explicit brief, initial content and the reserved identifiers. The Host validates built package exports and their referenced files under the reserved root, then stages and revalidates the copy that it will publish. Metadata validation can run without evaluating runtime or Client code.

The candidate store keys retained trees by the reviewed SHA-256 and serializes publication with the profile plugin-management lock. Reuse requires an exact digest match on the retained tree. Keeping the candidate path outside the installed registry allows retries to reuse reviewed bytes while activation remains a separate transaction.

The native profile keeps Creator selection and withdrawn reservations in the same registry document as native bundle selection. A Creator package uses the `@dsh-local/` namespace and one reviewed revision per name. Install and Restore recapture the retained tree before publishing. Undo needs the recorded digest and can withdraw a damaged candidate. A retry of a previous Install cannot reselect a withdrawn revision. Restore is the explicit reselect operation.

Use the existing profile bundle registry for publication and the Client graph for contributed surfaces. Plugin activation and disposal follow the existing runtime rules for their Host and Client contributions. One action card owns generation, cancellation, install status and the installed bundle reference. Undo removes that reference and retains the checked artifact. Restore checks and reinstalls the retained version. Durable receipts let the reopened card reconcile installation with the registry.

Native Web reads the selected revisions at startup and on profile document changes, including writes by a separate CLI process. Its immutable accepted Client catalog supplies both the boot and live graphs and the exact-revision asset responses. Activation uses the browser's existing factory registration and Loader effects. The native browser build's registration format and the packaged dependency set define the executable Client input. Activation of generated Host entries is a separate capability.

Creator completion requires the caller-owned structured result with `ready: true`. The approval associates one job and package identity with the action card. Release the child before admission reads its workspace. Keep the saved profile decision and runtime application outcome distinct so the card can recover a committed install after restart and report a failed Client activation. [DeepSeek Creator completion](https://github.com/deepseek-ai/deepseek-harness/blob/741a7ae1a55f760398cf93ae3fd9dbd97cb07e90/packages/extensions/creation-recommendations/src/index.ts#L263-L379) [DeepSeek Client entry reconciliation](https://github.com/deepseek-ai/deepseek-harness/blob/741a7ae1a55f760398cf93ae3fd9dbd97cb07e90/packages/client/modules/src/client/entries.ts#L286-L337)

## Alternatives considered

**Copy the whole parent transcript into a Creator request.** The creation job needs the agreed brief and initial content. Parent history can contain unrelated instructions, tool results or credentials and expands the inputs the generated package may consume.

**Install any locally valid Cordis patch.** A generated package owns an assigned identity and its inserted rows. Allowing it to edit other rows would let a card modify existing Host settings or another installed bundle.

## Acceptance criteria

- A recorded recommendation card offers placement, creates a Creator child after the user chooses to proceed, and tracks generation and installation.
- The Host refuses a mismatched package identity, foreign or duplicate rows, unsafe file references, and missing built Host or Client entries before publication.
- A valid staged bundle appears once in the owner profile and mounts its Client surface through the normal Client graph. Agent preset switching leaves the shared registry stable.
- Cancellation, restart reconciliation, undo and restore preserve the owner-scoped artifact and its receipt. The assembled keyless replay observes the mounted surface and its removal through the ordinary entry points.

## Native scope

The conversation card uses the existing Spawn provider and caller-owned structured output. It admits a child only after **Create** and requires a parent that permits workspace writes. The child has a private directory and receives the explicit brief and seed content without parent history. Native `read`, `write`, and `edit` suffice for writing a browser-compatible package. Restricting the tool catalog avoids launching a shell or delegating the package write to another child.

The reservation uses the profile's directory handle. The child records its working directory in the same canonical form as a workspace registration. On Windows that form uses the ordinary drive or UNC path so the working-directory check can compare the saved root to the directory resolved at turn start.

The Host records `creating` and `installing` in the session before publishing the package to the profile registry. Cancellation is accepted while the card is creating. The next action reconciles an interrupted receipt with profile selection. The native Client graph offers `conversation.view` and `sidebar.footer.action` contributions. Right-sidebar placement, generated Host execution, and a durable Client activation acknowledgment are pending.

## Risks

An artifact can satisfy structural validation while its code still has runtime side effects. Validation and containment precede activation under the existing Host and Client policy. The installed copy needs an independent check because the source workspace can change concurrently. This workflow produces an installed profile bundle with a durable receipt. The [temporary Cordis runtime design](2026-08-08-cordis-web-dynamic-packages.md) covers separate in-process development behavior.
