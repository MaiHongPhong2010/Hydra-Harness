# Agent Note: Keep device description collection in the browser plugin

Status: implemented

## Problem

A Device Hub consumer needs to describe the connecting browser even when its Host runs on another computer. Account metadata and the Host operating system describe different subjects. Browser signals vary in precision and can be absent.

## Decision

The shared Web bundle mounts one [browser device information service](../../../../packages/client/ui-device-info/README.md). The service reads the current document when called. Its result pairs each reported field with its evidence and each missing field with a reason. Collection requires neither an account nor a connected Host.

## Alternatives considered

**Classify the device from the Host request's User-Agent.** The browser can refine its local signals with features needed to distinguish an iPad using a desktop User-Agent. Host request headers omit those features.

**Capture the description at browser boot.** A consumer owns when to collect and where to send it. A synchronous read keeps collection independent of login, persistence and telemetry.

## Consequences

Agent presets share the same browser service. It contributes zero model input and writes no durable state. A Device Hub consumer owns authenticated association and retention separately. Browser descriptions do not establish identity.

## Verification

The [package fixtures](../../../../packages/client/ui-device-info/tests) cover User-Agent precedence and reduction, browser feature evidence, on-demand reads, and service disposal. The packaged Windows Web browser check exercises one service instance across preset switches and observes no I/O or Session messages from reads.
