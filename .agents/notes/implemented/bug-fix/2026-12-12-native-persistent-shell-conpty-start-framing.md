# Agent Note: Persistent shell start framing through ConPTY

Status: implemented

## Problem

ConPTY can append ANSI erase commands between a persistent shell's complete private start marker and its CRLF. Its output can use clear-to-end-of-line or erase a specific number of cells left by the prompt. A reader that rejects either representation misses the opening frame even when the shell emits a successful completion frame, leaving the tool call waiting until its deadline.

## Decision

The [persistent shell capture reader](../../../../apps/desktop-rust/src/rust_host_persistent_shell.rs) accepts the exact expected start marker followed by LF, CRLF, or one recognized erase command followed by CRLF: `ESC[K`, `ESC[0K`, or `ESC[nX`. The erase-character count uses canonical positive decimal digits from 1 through 32767, the maximum supported terminal dimension. Its pending buffer retains the longest complete ending across arbitrary chunk splits. Marker identity and completion status parsing remain exact. Other terminal commands after the marker do not open capture.

## Alternatives considered

**Increasing fixture deadlines.** The failed native HTTP runs contain successful shell completion bytes, so extra waiting cannot repair a missed opening frame.

**Removing arbitrary ANSI sequences before matching.** General terminal normalization would accept more framing forms than the observed erase commands require and complicate bounded incremental parsing.

## Consequences

PowerShell startup accepts ConPTY's terminal cleanup without changing shell authority, process ownership, output limits or timeouts. Unit cases cover every two-chunk split, individual bytes, split marker echoes, wrong marker identities and unsupported terminal suffixes. The existing Minimal HTTP scenario retains its state, policy and process-tree assertions.
