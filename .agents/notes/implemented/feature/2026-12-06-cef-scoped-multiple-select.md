# Agent Note: Scoped native multiple selection

Status: implemented

## Problem

Browser child form values accepted one option label. Filling a native multiple select twice replaced the first selection. In a Windows Desktop fixture, GPT-6-Astra's two fills left Tin selected after Copper.

## Decision

The scoped form tool accepts `optionLabels` for a native multiple select. It resolves each exact label to one enabled option before changing the field, applies the complete selection in one renderer call, and checks the result after the input and change handlers. An empty list clears the selection. The assigned tab, document and issued control reference authorize the same operation in the main document and permitted iframes.

## Alternatives considered

**Use keyboard modifiers to toggle each option.** The result depends on the existing selection and focus, and page handlers can run between intermediate changes.

## Consequences

One form field can express the complete selection. Duplicate visible labels and disabled options fail before the field changes. The existing string form value continues to support one option, text, and checked state.

## Verification

The Windows Browser child context fixture sets two distinct options in the assigned main document and the nested cross-origin order form. Each page reports that the full selection reached its own form.
