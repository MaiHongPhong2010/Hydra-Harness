# Agent Note: CEF observation delivery across bounded replies

Status: implemented

## Problem

A Browser child receives at most 8 KB from an observation. The lab used the full internal capture as its delivery history, so a second observation could say the page was unchanged after the first had omitted most of a region or entire regions. Ref updates and removed regions could also disappear when the response reached its limits.

## Decision

Each child view records how many priority-ordered entries it has sent for each current region. A bounded response can continue a region with an entry offset and indicate that another observation can deliver more. A changed region starts at its first entry. Stable regions continue at the next unsent entry. The lab keeps unsent removal notices and ref updates alongside region progress. Current changes and ref updates take precedence over previously omitted entries.

The current worker capture still determines reference validity. A new document, pending observation, or dialog clears delivery progress. The full snapshot comparison mode keeps its independent full replies.

## Alternatives considered

**Repeat the changed page from the beginning.** A high-priority region could fill every reply and conceal the remaining regions indefinitely. Repeating those entries also spends input tokens without adding page evidence.

## Consequences

The subagent can continue a clipped observation or look up a narrower region. A later update retires old refs before issuing replacements, including replacements still waiting to be sent. Each observation stays within the same output budget.
