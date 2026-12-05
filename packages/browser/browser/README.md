# Browser service

The `ctx.browsers` service gives a Browser provider, tool consumer, and `page-memory` one set of action, observation, and error types. Callers supply the owning agent and pass cancellation through the execution context.

Providers advertise raw CDP access and native CDP diagnostics separately. Native diagnostics cover approved metrics and lifecycle reads. Consumers refresh their available tools when the effective capability changes.

## Model Experience

Indirectly, through the Browser tool consumer that renders observations.

#### KV Cache effect

The service interface adds no request tokens.

## Known Limitations and Deferred Work

- Individual providers supply browser automation, permissions, and tab lifetime. See [the Browser packages](../README.md) for their entry points.
