# Agent Note: Windows annotation in open shadow roots

Status: implemented

## Problem

Document hit testing can return a Web Component's host when a user clicks an internal control. A crop of the host can include unrelated text and form fields.

## Decision

Resolve the hit within each accessible shadow root before mapping any nested iframe. Recheck the selected element and rectangle if screenshot confirmation delays delivery.

## Alternatives considered

A single hit per root can return the annotation overlay above the component. Using the ordered hits lets the picker find the first element owned by that root.

## Consequences

The selected control provides the preview and crop bounds. A closed shadow root exposes its host to document hit testing.

## Verification

The native annotation Ask fixture checks the serialized element and exact crop of a button in an open shadow root in the main document and a same-origin iframe. The neighboring input sits outside the expected crop.
