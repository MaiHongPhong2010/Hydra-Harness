# Task: Chat slash commands

Status: completed
Updated: 2026-12-13

## Objective

Expose init, fast, branch, rename, new, model, reasoning, status, MCP, Archive and share in the chat composer. Preserve provider, workspace and session isolation.

## Plan

- [x] Identify the existing command registry, model directory, session fork and account usage APIs.
- [x] Connect client commands to session operations and provider capabilities.
- [x] Add explicit fork placement and a credential-free selector for account usage on the native Host.
- [x] Verify focused packages, Rust tests, documentation and assembled headless flows.

## Verification

The packaged Rust Host and a headless browser exercised all eleven commands in an isolated workspace. A loopback model used the native write tool to create AGENTS.md. The browser verified both speed paths, High effort, context usage, MCP state and both rename flows. A separate export included all 55 user messages and replies in order across multiple history pages. No live account was queried.

The native run passed 15 unit and 26 HTTP cases, including Git worktrees. The GUI run passed 6,005 tests with two skips. Focused checks covered the final history and MCP changes. Host and client TypeScript, scoped lint, the Web replay, the native package build and all 28 documentation gates passed.

## Existing issue

The client domain graph check reports the same 30 file and import pairs as commit df6b99491e. No new violation was observed.
