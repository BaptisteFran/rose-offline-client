# Modern desktop inventory and quickbars (RmlUi 6.2)

Load `inventory.rml` + `inventory.rcss` and `quickbars.rml` + `quickbars.rcss` as separate, opt-in documents. Embed each pair with `include_str!`; replace the `<link>` with `<style>` containing its RCSS before loading from memory, so styles apply on the first layout pass. Use the context's overlay size and show only documents the host is ready to use. Inventory defaults to `z-index: 1`, above the quickbars even after a lock button takes focus; the host can override document stacking for other popups. Register Tahoma (labels) and Georgia (inventory title), or override the font on `#rose-inventory`, `#inventory-titlebar`, and `#rose-quickbars` with the host's registered face. Background canvas is click-through; panel and slot hit areas are not.

## Inventory

`inventory-window` starts with `inv-hidden`. Remove that class to open; bind `inventory-close` to close it. `inventory-titlebar` is the drag handle: to reposition, set `left`/`top` on `inventory-placement` and reset its `margin-top` to `0`. The 48px title and 44px close target stay outside the square scrolling region. Default wide-desktop anchor is `(200, 200)` when height is at least 620px; below that the source's `max(6px, height - 420px)` applies. The 300px natural Avatar/Costume frame (288px for PAT) follows the content; 40px slots have 2px margins. Avatar/Costume retain the web's inline row breaks; PAT uses a 44px square pitch.

RmlUi's `tabset` already switches the views on click: `inventory-tab-avatar`, `inventory-tab-costume`, `inventory-tab-pat`. `inventory-avatar-tab-{equipment,consume,material}` and `inventory-costume-tab-{equipment,consume,material}` each keep their own selection. The corresponding panel IDs are `inventory-{avatar,costume}-{equipment,consume,material}`. No host code is needed to show/hide the tab bodies.

| Slot IDs | Data/behavior |
| --- | --- |
| `inventory-slot-1`…`inventory-slot-120` | Canonical bag slots, row-major, 6×5 per page. For suffix `N`, page is `(N-1)/30` and index `(N-1)%30` (integer arithmetic): Equipment, Consumables, Materials, Vehicles. `91`–`120` appear under PAT. |
| `costume-inventory-slot-1`…`costume-inventory-slot-90` | Mirrors the same bag items, not extra storage. Equipment-page activation from this view equips cosmetically; Consume and Material retain their usual activation. |
| `equip-slot-1`…`equip-slot-11` | Web `INVEQUIPIDX`: face, head, body, back, hands, feet, weapon, offhand, necklace, ring, earring. The layout preserves the center gear columns, left accessories and right ammo. |
| `costume-slot-1`…`costume-slot-8`; `costume-equip-slot-9`…`costume-equip-slot-11` | Cosmetic equipment and mirrored real accessories, respectively. |
| `ammo-slot-0`…`ammo-slot-2`; `costume-ammo-slot-0`…`costume-ammo-slot-2` | Arrow, bullet, throw ammo. The Costume copies mirror the same equipment. |
| `vehicle-slot-0`…`vehicle-slot-3` | Equipped body, engine, legs, arms. |

- Bind `inventory-sort-0`/`-1`/`-2` to the existing server-authoritative sort for the indicated page. Only Avatar has Sort in the web template. Use `inv-disabled` if unavailable; don't rearrange the DOM as the source of truth.
- Set plain text in `inventory-weight` and `inventory-costume-weight` to `current / max`, and in `inventory-zulies` and `inventory-costume-zulies` to formatted money. `inventory-drop-zulies` is Avatar's drop-amount action. It has a text fallback; register the real `rosebrowser/client/img/icons/ZULIES.png` as `zulies.png` relative to the document source and enable `inv-zulies-icon` for the 20×20 face.
- PAT values: `inventory-pat-type`, `-attack`, `-defense`, `-move-speed`, `-fuel`, `-magic-defense`, `-attack-speed` (all prefixed `inventory-pat`). Feed resolved stats, not fabricated placeholders.

## Quickbars

`quickbar` and `quickbar2` each have twelve slots and start visible when the document is shown. Toggle `quick-hidden` on either bar for visibility. At normal desktop sizes (at least 573px wide and over 500px tall), the 561×62px bars center horizontally at bottom offsets 10px and 78px. The web's narrow-window wrap and short-height 28px slots are included; touch layout is not. `quickbar-drag` and `quickbar2-drag` are the 8px drag strips; for a saved position override `left`/`top`, set `margin-left: 0` and `bottom: auto`. Use the separate `quickbar-lock` and `quickbar2-lock` click targets and reflect each bar's state with `quick-locked` on its root. The host enforces that lock on dragging, not activation.

- `quick-slot-N`: global IDs `0`–`11` (1–9, 0, `-`, `=`) and `12`–`23` (F1–F12), not the Rust/server page number. Convert to `(N / 8, N % 8)` for the existing hotbar. No desktop potion/page/target/attack buttons are drawn.
- Replace only the children of `quick-slot-N-content` to draw an item/skill. `quick-slot-N-key` can be set with `set_text`; put `Lv. N` in `quick-slot-N-level` only above skill level 1. The native stack count sits at the upper right so it doesn't cover the centered key hint. Set `height` on `quick-slot-N-cooldown` to the remaining percent, `0%` when inactive.

For either document, inject trusted icon markup with `.slot-icon` (40×40 registered texture/sprite) and optional `.slot-count` via `set_inner_rml`. Inventory attaches it directly to the slot; `.slot-sale-overlay` is available for NPC sell staging. Use `set_text` for data strings. Clear the payload when its item/skill disappears. The host still owns inventory use/equip, bank/drop/preview/context actions, drag-and-drop, tooltips, cooldown timing, shortcuts, and command/ack plumbing. Keep the existing eGUI paths until the relevant actions are wired and checked.

## Provenance and differences

Paths in the first two bullets are under `rosebrowser/client/gui/dialogs/`:

- Inventory: `templates/inventory.html:1–182`, `inventory.js:9–145,419–448,556–615`, `templates/style.less:506–573,1542–1600,1654–1709`, and `templates/mobile-panels.less:19–135`. Horizontal tab behavior: `rosebrowser/client/gui/widgets/tabpanel.js:3–66`.
- Quickbars: `templates/quickbar.html:1–9`, `quickbar.js:17–35,81–110,190–248,304–323,523–602`, `templates/style.less:575–642,2376–2484`, `templates/mobile.less:298–343`, and the later `templates/mobile-desktop-hud.less:3–38,111–145,158–167`. Centering: `rosebrowser/client/gui/widgets/dialog.js:44–51`.
- Native cross-check: `rose-offline-client/src/ui/ui_inventory_system.rs:31–99,558–678,704–821`, `ui_hotbar_system.rs:35–106,123–166,218–288,305–395` in the same directory. The older `Rose_Engine/Client/Interface/DLGs/CItemDlg.cpp:229–293,1507–1541` and `QuickToolBAR.cpp:108–145,359–365` under `legacy_rose_offline_client/original_irose_server_client/` use the sprite/XML client, not Modern browser geometry.

Angled gradients are mesh-based approximations. No backdrop blur, box shadows, rounded stencil masks, emoji font, or sprite sheets are required. The close face and padlocks use simple geometry, and the short inventory scroll keeps titlebar and close fixed instead of applying browser zoom. Icon recoloring, gem sockets and other special item decorations are not supplied by these assets.
