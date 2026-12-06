# Agent Note: Restore user tabs after a CEF worker exit

Status: implemented

## Problem

The Native Host survives a CEF worker failure and cancels its browser task. Replacing the worker removes the open user tab addresses and selection from the Browser panel.

## Decision

The Native Host holds the user-controlled HTTP(S) addresses and selection in memory after abnormal CEF exit. The Browser panel offers **Restore tabs** once a new user tab can receive the action. The CEF worker checks the visible tab and window, creates the replacement tabs, and starts ordinary user navigations. The saved addresses remain in the Host until the worker accepts the action.

## Alternatives considered

Automatic navigation during worker startup can repeat network requests while Hydra recovers. A user action controls when the recovered addresses load.

## Consequences

Recovery represents addresses and selection. The failed worker's agent assignment ends when that worker exits. The current Host session owns the recovery entry.

## Verification

On Windows, GPT-6-Astra has a pending Browser wait when the owned CEF process is terminated. The current worker and its Chromium helpers exit. The parent reports cancellation, the Browser presents a replacement tab, and the fixture records no navigation until the Restore tabs action. The action reloads both user addresses, selects the previously displayed address, and leaves the interrupted agent address at its original visit count.
