# Agent Note: Publish DeepSeek chat exports as native Sessions

Status: implemented

## Problem

The [DeepSeek website import](https://github.com/deepseek-ai/deepseek-harness/blob/741a7ae1a55f760398cf93ae3fd9dbd97cb07e90/packages/account/deepseek-chat-import/README.md) converts export format version 3 into resumable Sessions. The native Host needs to preserve the chosen branch and original chronology using its own Session store and workspace permissions.

## Decision

One native Host plugin owns both archive upload and signed-in account import. The Host stages the archive in an anonymous private file. It validates the archive index before publishing a Session, selects the most recent conversations, and replaces failed selections with older candidates up to the configured limit. It validates each converted transcript through the native Session log before atomically publishing the Session and adding its membership to the registered workspace.

The importer preserves the selected message branch, source timestamps, pinned title and model-visible user, reasoning and tool history. The native attachment store verifies and normalizes images. Files recorded without bytes remain visible as references. The importer retains the chosen workspace's own permissions and preset.

Account requests stay bound to the credential that started the operation. A separate download client reads the signed ZIP URL without sending the account credential. Both sources share the same import slot and archive converter. The response stream reports progress and owns cancellation.

## Alternatives considered

**Store the original export as an attachment to an empty Session.** A ZIP attachment would require the model to reconstruct the branch and could omit history needed for the next request. The Session log supports ordinary conversation replay and native transcript views.

**Extract the ZIP to the workspace.** The importer needs named entries and bounded reads. Streaming the staged file through the ZIP reader lets archive filenames remain lookup data and keeps the workspace available for the imported Session's actual work.

## Consequences

Imports respect Host limits and workspace authority. A later import of the same export creates new Sessions as the upstream flow does. Cancellation retains committed Sessions. DeepSeek account availability and archive format changes remain external integration dependencies.

## Verification

The [native HTTP fixture](../../../../apps/desktop-rust/tests/fixtures/rust-host-deepseek-import.rs) checks versioned ZIP admission, branch and attachment replay, workspace membership, and model continuation. The account transport fixtures use loopback mocks for export polling and signed downloads.
