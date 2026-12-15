# `@hydraharness/harness-client-ui-jev`

Browser credential contribution to **Settings → Models → Decision model**. The [Models plugin](../ui-settings-models/README.md) owns the shared selector for session models, configured conversation routes, and the optional Jev service. This contribution renders only when the Host exposes the `jev` settings namespace and the user selects the dedicated Jev route.

The contribution registers and disposes `settings.models.decision`. Owner props carry read-only state, value-free credential descriptors, and `openSection(id)` navigation. The shared settings mirror supplies the Host's resolved Jev model and credential reference. **Configure Jev** opens a blank, write-only key field. Apply uses the existing Credentials API and clears the draft only after acknowledgement. Apply requires a writable view, current Jev settings, and no outstanding credential write. Failures retain the draft for retry, and closing the editor clears it. Credential updates refresh the status without exposing a secret. The dedicated Jev service is separate from the Host conversation catalog.

## Model Experience

### Provider configuration

#### What the model sees

The UI registers no model-facing text. It configures the independent `ctx.jev` capability consumed by the [decision tools](../../browser/browser-decisions/README.md).

#### Token effect

Zero; opening the editor and saving a credential make no model request.

#### KV Cache effect

The conversation prefix and model route are unchanged by credential edits.

## Known Limitations and Deferred Work

- The card exposes the resolved model label; endpoint and model editing remain Host configuration concerns.
- Opening the credential editor makes no Jev request.
