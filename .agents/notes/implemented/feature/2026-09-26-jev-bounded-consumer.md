# Agent Note: Jev bounded consumer enablement

Status: implemented

## Problem

Enabling a unary provider does not by itself tell an agent how to ask for advice. Users need a discoverable consumer and a way to stop requests independently of credentials.

## Decision

The [decision model plugin](2026-12-16-decision-model-routing.md) owns the preference and advisory tools. Selecting the dedicated Jev route connects those tools to the [Jev service](2026-09-22-jev-decision-plugin-ui-provider.md). Its optional provider mount is independent of the consumer. Off blocks new requests without interrupting admitted calls or clearing credentials.

## Alternatives considered

Exposing Jev as a chat adapter would require conversation streams its unary API does not provide. Coupling all decision tools to the Jev group would disable unrelated conversation providers.

## Consequences

The initiating agent decides when to request a bounded choice. A missing provider or key yields unavailable advice and does not alter the ordinary execution policy.
