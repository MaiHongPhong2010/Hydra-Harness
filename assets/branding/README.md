# Hydra harness artwork

[`hydra.png`](hydra.png) is the original supplied transparent artwork. The product name is **Hydra harness**. DeepSeek remains the external provider name; upstream trademark guidance is retained in [BRAND_GUIDELINES.md](../../BRAND_GUIDELINES.md).

[`hydra-hover.gif`](hydra-hover.gif) supplies the website animation. The React client uses the [vector tracing](../../packages/client/ui-primitives/src/hydra-logo-paths.ts) of the original mark. It animates SVG geometry on hover and respects reduced motion.

Regenerate the raster assets for the app/site `hydra.png`, website wordmark, desktop/browser icons, and attribution badge from this source:

```sh
uv run --with pillow python scripts/gen-brand-assets.py
```

The generator crops transparent padding and scales the supplied artwork without changing its colors. Regenerating the raster assets leaves the client SVG paths unchanged. The Desktop build embeds its PNG and ICO from [its icons directory](../../apps/desktop/icons). Rebuild the apps and documentation site after regeneration.

On Windows, the Desktop app and its Start Menu and Desktop shortcuts use the same AppUserModelID. The shortcut uses the icon embedded in the Desktop executable. The legacy Electron reference uses `org.hydraharness.desktop.window` for its windows and has a separate ID for notifications.
