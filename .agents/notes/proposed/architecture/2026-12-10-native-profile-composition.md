# Agent Note: Scoped native profile composition

Status: proposed

Date: 2026-12-10

## Problem

The native Host must preserve layered configuration, per-Agent tool scopes and imported data while replacing the Node runtime. Package and RPC counts do not identify missing default consumers or prove that an imported profile can be activated safely.

## Proposal

Resolve layers once into a private graph preserving values, expressions, dependency declarations, source identity and isolation. Compile separate Host, Agent/preset and sealed client-artifact plans. Reuse owned configuration validators and explicit package adapters; reject enabled unsupported configuration or metadata before effects. Raw values never enter diagnostics.

Inventory and boot consume the same analysis. Activation publishes only a validated plan into a new dedicated home with input/output fingerprints and an ownership receipt. Preserve the source installation and data. The [inventory decision](../../implemented/architecture/2026-12-08-rust-profile-migration-inventory.md) retains read-only and readiness authority.

Activated profiles use the [versioned native ownership layout](../../implemented/architecture/2026-12-10-native-profile-format.md), independently of the unchanged session-log format. Keep legacy profiles as migration sources and require the new runtime's guards before its own mutations. A directory marker excludes older chat writers but cannot retroactively guard historical plugin-management commands. Do not upgrade source markers in place.

Configuration prerequisites include real Todo parallel policy and subagent provider bindings with durable tree budgets. Provider availability and per-Agent tool selection remain distinct.

The implemented [default consumer expansion](../../implemented/architecture/2026-12-10-native-default-tool-consumers.md) covers the Node bundle's version-read, Obsidian and media tools. Builtin plans select their registrations explicitly; authored Agents do not inherit them through a global provider. Version-read bounds belong to the Agent consumer. Obsidian endpoints and media provider configuration remain Host-owned so a preset cannot redirect a Host credential.

## Alternatives considered

**Map package names to global booleans.** Web disables Host tools and reintroduces them in Agent presets; flattening changes scope. **Run arbitrary Node configuration.** It retains the runtime dependency and uncontrolled effects. **Activate a partial plan.** It hides missing behavior.

## Acceptance criteria

Verify layer replacement, dependency/isolation errors, different tool sets in one Host, configuration effects, restart and pre-effect refusal. Exercise activation through real native entry points with source bytes unchanged and explicit rollback.

Verify older accepted chat entry points refuse the new profile before writing and record the separate legacy plugin-management limitation. Rollback opens the preserved source profile. The new runtime must reject malformed or unsupported ownership versions before its own mutation paths.

The default consumer decision records passing native executable and transcript checks for all nine tools. Imported-profile activation still requires its own distribution, startup benchmark, rollback and pre-effect refusal evidence; consumer acceptance does not establish full composition or cutover readiness.

## Risks

Full authored compositions and dynamic definitions need additional ports. Expressions require supported explicit translations. Registration count alone cannot establish cutover readiness or platform parity.
