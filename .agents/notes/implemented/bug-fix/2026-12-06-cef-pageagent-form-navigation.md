# Agent Note: Continue CEF PageAgent across native form submissions

Status: implemented

## Problem

A PageAgent click can successfully submit an HTML form and still end the task when Chromium commits the confirmation page. Retrying after the stop can duplicate an operation that already reached the server.

## Decision

During the final native pointer release for an observed submit control, the worker captures its live HTTP(S) action and method. The worker recognizes the submit navigation only when its tab, document, user gesture, Chromium form transition, method, and endpoint match. It associates the first matching main resource with Chromium's request identifier and keeps that identity across redirects. New origins still go through the owning session's Browsing approval. The existing PageAgent navigation completion waits for the destination and issues fresh observation indexes there.

## Alternatives considered

**Load the form action as a Browser navigate command.** Chromium's native submission owns the method, validation, fields, and redirect semantics. A fresh navigation would discard them or send an extra request.

**Carry the task across every change after a click.** Matching only the timing would associate a competing navigation or an unrelated document replacement with the user's submit action.

## Consequences

A native submit action that keeps the current document returns to the ordinary observation flow after a short wait for the request to start. HTML GET fields appear in Chromium's query string, so the GET match checks the origin and path rather than reading or reconstructing submitted fields. POST additionally checks the action query. Browsing approval can stop a redirect after the original submission has reached its destination server.
