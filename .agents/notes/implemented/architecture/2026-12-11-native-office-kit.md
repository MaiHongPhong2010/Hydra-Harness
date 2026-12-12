# Agent Note: Run document operations through one native Office provider

Status: implemented

## Problem

DeepSeek's [Office Kit](https://github.com/deepseek-ai/deepseek-harness/blob/da0d9842537f4ce472691d53ad9467eaa5a0b0a8/packages/document/office-kit/README.md) owns file conversion, formula recalculation and document rendering. A separate [tool consumer](https://github.com/deepseek-ai/deepseek-harness/blob/da0d9842537f4ce472691d53ad9467eaa5a0b0a8/packages/document/tool-document/README.md) makes those operations available after a successful Office skill invocation. The chosen Agent preset must select the registrations without gaining authority over Host executables or their output store.

## Decision

Rust uses one `hydra-native:office-kit` provider. It resolves the application-supplied native engine package and optional Poppler executables at startup. Each invocation reads a version-checked, bounded snapshot through the calling Session's workspace authority. A managed process runs against private invocation files. The Host publishes document images through the existing immutable attachment store and saves converted files under the root Session's temporary output ownership.

Standard and Code select the same tool registrations. A successful committed Office skill load enables them for the live Agent. Restored native Agent histories derive activation from their saved tool declarations. A Code Mode header declares only `run_code`, so a cold Code Mode Agent must load the skill again. No session event format changes are required.

## Alternatives considered

**Invoke an arbitrary system office command.** The upstream native worker exposes the render geometry and recalculation operations needed by the tool contract. The Host configures its location once and passes no model-supplied executable path.

**Write converted documents into the workspace directly.** The managed output is a source for the Agent's ordinary authorized copy. That preserves the original input and keeps destination writes under the session's permission policy.

## Consequences

The native engine requires a compatible distribution payload. DeepSeek also owns an editor, preview cache, and OOXML font inventory and fallback pipeline. Those capabilities remain separate requirements for complete provider parity.

## Verification

The [Office Host fixtures](../../../../apps/desktop-rust/tests/fixtures/rust-host-office.rs) exercise direct, nested, and user activation, schema visibility across presets, stable absent-engine errors, and native and PTC restart behavior. The engine and storage tests cover render geometry, bounded output parsing, exact input versions, output ownership and cleanup.
