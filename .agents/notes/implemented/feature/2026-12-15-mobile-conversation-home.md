# Agent Note: Mobile conversation home

Status: implemented

## Problem

At 390 px the sidebar rail took 56 px from every conversation. The centered input had little space for its tools and moved out of reach when the keyboard opened. Replacing the sidebar or composer tree on resize would also discard local state such as open Settings views.

## Decision

In Web windows up to 600 CSS pixels wide, the frame keeps navigation and details mounted as drawers. Their focus handling is shared with dialogs. The native desktop shell retains its column layout. The conversation keeps a single composer, docked above the bottom inset. The mobile model menu aligns to its toolbar so a narrow trigger cannot push it past the screen edge.

Chat lists recent conversations or offers editable draft starters. Work lists available project workspaces. Switching home views changes only the shortcuts. Opening a conversation and selecting a workspace use existing session navigation and draft transfer.

## Alternatives considered

Leaving the rail visible makes navigation one tap faster but limits room for the draft and model selector. A separate mobile composer would duplicate input handling, attachments and permission controls.

## Consequences

Navigation takes a tap to open. The draft remains attached to the same input across viewport changes. Mobile users explicitly focus the input to open their keyboard. The assembled touch test covers draft retention, drawer dismissal, model menu bounds and the bottom inset at short and narrow viewport sizes.
