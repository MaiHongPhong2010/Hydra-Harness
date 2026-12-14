# Agent Note: Stable client command ordering

Status: implemented

## Problem

Client plugins activate independently. Their slash commands entered the menu in registration order, so the same build could produce different menu ordering on different hosts. A stale menu snapshot also left the shared lifecycle test page with an open menu and prevented its recorded prompt from being sent. The projectless picker snapshot could capture either the cold placeholder or the selected standalone chat.

## Decision

The [command service](../../../../packages/client/ui-commands/src/client/service.ts) retains the Host directory order and appends client contributions in their normalized command-name order. Fuzzy scoring keeps its existing priorities and uses that stable order for equal matches. Availability and plugin disposal still apply on each query.

The [projectless browser scenario](../../../../apps/web/tests/general-experience.e2e.ts) creates and opens its own standalone session and waits for its label before opening the picker. The private task workspace remains absent from the picker. After the Host disables optional plugins, the settings scenario waits for the client to remove the suggested prompts switch. It verifies that the switch stays absent after reload and returns when plugins are enabled again. The [lifecycle snapshot](../../../../apps/web/tests/snapshots/lifecycle-chrome/command-menu.expected.md) includes all composed commands in the deterministic order.

## Alternatives considered

**Prescribe plugin activation order.** This would add service dependencies between independent features.

**Sort browser snapshot text.** This would leave the product order unstable and stop checking the visible order.

## Consequences

Client commands use case-insensitive name order in an unfiltered menu. Host commands keep their priority. Adding or removing a plugin changes only the available rows, without changing the relative order of the remaining client names.

## Verification

The command regression registers the same contributions in both orders and checks Host priority, mixed-case names and equal fuzzy matches. The assembled browser scenarios check the full menu, selection, prompt delivery, persistence and projectless picker behavior.
