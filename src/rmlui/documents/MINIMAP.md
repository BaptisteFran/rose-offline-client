# Modern desktop minimap (RmlUi 6.2)

This standalone document follows the web's **Modern** theme (`data-ui-theme="mobile"`), with desktop input. Sources are `rosebrowser/client/gui/dialogs/minimap.js` and `templates/minimap.html`, `templates/mobile-minimap.less`, plus the fullscreen/marker base rules in `templates/mobile.less` and `templates/style.less` (paths under `rosebrowser/client/gui/dialogs/`). It does not replace the legacy minimap or implement map loading, projection, pan, zoom, state, or input dispatch.

## Embed and layer

Like [the HUD](README.md) and [chat](CHAT.md), embed `minimap.rml` and `minimap.rcss` with `include_str!`, and replace the exact `<link type="text/rcss" href="minimap.rcss" />` with an inline `<style>` when loading from memory. Use the same Tahoma/Georgia faces or registered fallbacks. Embed `minimap_atlas.tga` with `include_bytes!` and register it **before document load** as `?rose-minimap-atlas`, **96 × 64 source pixels**, decoded as RGBA8 and supplied to the compositor like the HUD menu atlas. Register zone textures separately; none are bundled here.

Load after the passive HUD/quickbars at the shared z-index `0`. The docked map is below chat (`0.5`) and inventory (`1`). Set `minimap-expanded` on `rose-minimap` to switch the same elements to fullscreen at `1.5`, below the launcher (`2` for the RmlUi menu; native launcher retains its own input/paint priority). Suppress the minimap document while the menu is open without clearing the expanded state. The docked background outside the viewport/buttons is click-through; the expanded frame covers and takes hits in its header/footer. The frame itself has no action.

## Host contract

Measure in logical points. If using the bridge's framebuffer boxes, subtract the viewport's top-left and divide by the context `dp_ratio` before writing local positions in `dp`.

| ID(s) | Contract |
| --- | --- |
| `minimap-viewport` | Measure this laid-out box after resize/expand; it has no border, padding, or radius. Its top-left is the local map origin. It handles map-region hits and rectangular scissoring. In docked mode the host masks **only the external map image** to the inscribed circle; if input should follow that circle, reject corner hits in the host too. No circle mask in expanded mode. |
| `minimap-image` | Viewport-sized, noninteractive image layer. Insert the external `<img>` here, and set its inline `left`, `top`, `width`, `height` in `dp` relative to the viewport. The layer itself stays at `(0, 0)` with viewport dimensions. |
| `minimap-markers` | Append one positioned element per marker with `minimap-marker` plus exactly one of `minimap-npc`, `minimap-other`, `minimap-party`, or `minimap-player`. Set inline `left`/`top` in `dp` to the **center** in viewport coordinates; do not subtract half the size. Dots are 8 × 8 with −4dp margins. The player has a 16 × 16 box with −8dp margins and a 12 × 10 cream triangle pointing up at zero; optional `transform: rotate(…deg)` rotates about its center (positive clockwise), with no translation. Only NPCs opt into pointer events; give each an ID the adapter can map to its tooltip. Cull out-of-circle markers in docked mode; RCSS only clips at the rectangular edges. |
| `minimap-zone-name`, `minimap-coords`, `minimap-status` | Set literal text as for chat. The zone name is centered and ellipsized; coordinates (`x, y`) are expanded-only. Set a status such as `Loading map…` or `Map unavailable`; clearing the text hides its pill. |
| `minimap-expand`, `minimap-close` | Dispatch through the existing host actions to expand/collapse, not to unload the document. Expand is docked-only and Close is expanded-only. |
| `minimap-zoom-in`, `minimap-zoom-out` | Expanded-only. Apply `minimap-disabled` when the action is unavailable or at its zoom limit; it dims the control and disables its hits. |
| `minimap-calendar`, `minimap-roulette`, `minimap-dungeon` | Buttons in both modes, wired to the existing native actions. The document does not reproduce web-only event highlights, availability logic, or quest glyphs. |

## Layout and artwork

- **Docked:** top `18dp`, right `68dp`, square viewport side `clamp(104dp, 22% of the shorter context dimension, 152dp)`. At logical width `480dp` or below, use `88dp` at top `90dp`, as in the web's narrow rule. A separate teal backdrop/halo and 1dp gold rim do not change the viewport origin. North is centered at top `−10dp`; the 24dp title band is directly below. The 36dp buttons overhang the sides by 10dp: Calendar and Expand extend 4dp below the bottom, Roulette and Dungeon step up the left edge by 42dp each.
- **Expanded:** fullscreen teal frame; the square-cornered map fills the width between the `52dp` header and `22dp` coordinate footer. Calendar, Roulette and Dungeon are `40dp` at left `10/58/106dp`, top `6dp`. The `44dp` Close sits at top `4dp`, right `76dp` to avoid the launcher. The `44dp` zoom pair is stacked with a `2dp` gap, `8dp` from the viewport's bottom-right. These are desktop dimensions; no touch safe areas or draggable/resizable chrome.
- At `1280 × 720` logical points the docked viewport is `152 × 152` at `(1060, 18)`; expanded it is `1280 × 646` at `(0, 52)`. All chrome sizes are in `dp`; only sprite rectangles use source pixels.

`minimap_atlas.tga` is a top-origin, 32-bit true-color RLE TGA with six 32 × 32 cells and transparent gutters. The first row uses the actual calendar, roulette, and dungeon SVG paths with Modern cream styling. The second row contains the expand glyph approximation, player arrow, and north pip. To regenerate offline, run `python3 generate_minimap_atlas.py` with Pillow and `magick` on `PATH`. The RCSS uses sprite meshes, solid rounded decoration, text effects, and rectangular scissoring rather than browser shadows, rounded clipping, or filters.
