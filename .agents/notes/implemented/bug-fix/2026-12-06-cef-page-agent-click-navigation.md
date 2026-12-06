# Agent Note: CEF PageAgent click navigation

Status: implemented

## Problem

A website button can change the main document through JavaScript. CEF treated the new document as external to PageAgent, even when it followed the agent's direct click on an observed control. The task stopped after the site loaded its destination and could not read the result.

## Decision

The worker registers the observed click immediately before releasing its pointer. It adopts a main-document GET only while that click is current and CEF reports a user gesture. The click expires on the next model observation and has a 500 ms capture window. Native form submissions still match the observed submitter's action and method. The first resource request must match the captured destination and transition type, and later redirects retain its Chromium request identifier.

Adopting the request keeps the current task and tab assignment. Cross-origin destinations still go through the owning session's Browsing decision. The destination observation issues fresh indexes, and unrelated navigation still ends the task.

## Alternatives considered

**Resume after any document replacement.** A timer, another action, or a different request could replace the observed document and redirect the task's context.

## Consequences

PageAgent can verify the destination reached by a directly clicked button. The worker continues to distinguish a submitted form from a denied or failed confirmation destination. Navigation association uses the browser's gesture and request callbacks, including for pages that route through a redirect.
