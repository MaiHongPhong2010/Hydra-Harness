# Agent Note: Share address-based resources through the Web renderer

Status: implemented

## Problem

[DeepSeek's client resources](https://github.com/deepseek-ai/deepseek-harness/blob/da0d9842537f4ce472691d53ad9467eaa5a0b0a8/packages/client/resources/README.md) let a component hold live data known only by address. Hydra already binds typed observables to slot components. An addressed resource also needs provider registration and ownership shared across otherwise unrelated slots.

## Decision

The Web renderer provides one registry for its plugin lifetime. A client contribution registers one provider per protocol and extends the slot type map with its value type. Every slot scope binds the same `useResource` hook. Non-resource schemes and unknown protocols read as `none`. Each exact address has one observable. The first subscription or pin opens the provider, and the last release aborts the stream and discards its value. Removing a provider leaves its addresses available for a later registration.

Providers yield existing Typert result frames. Consumers can show the last successful value alongside the current failure. A later success clears the failure. Closing a stream invalidates its identity and clears its snapshot before abort callbacks run. Notifications use the current snapshot after abort so a callback can reopen the address without publishing stale state.

## Alternatives considered

**Fetch from every component.** Separate fetches duplicate provider work and drop the last snapshot when a view unmounts even if another view still needs the same data.

**Add a new boot bundle.** The existing renderer owns the shared slot data binding for all presets. The registry shares that lifetime.

## Verification

The [registry tests](../../../../packages/client/ui-renderer/tests/resources.client.spec.ts) exercise shared subscriptions, pins, late registration, failures, late frames, reentrant teardown and disposal. The [renderer tests](../../../../packages/client/ui-renderer/tests/ui-renderer.client.spec.tsx) check one live resource across root, session and session-maybe scopes. The assembled Web app in Chromium also exercised these scopes, provider unload and restoration, preset switches and an ordinary chat on the native Host using a test-only provider.

## Consequences

Snapshot sources remain reference-stable for the page lifetime. Providers must observe abort to stop pending work promptly. The resource transport remains in the protocol owner, including file and subagent authorization. Browser plugins get the resource capability through the existing Web renderer registration.
