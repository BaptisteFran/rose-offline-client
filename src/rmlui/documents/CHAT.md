# Modern desktop chat (RmlUi 6.2)

Embed `chat.rml` as its own document and replace its `<link type="text/rcss" href="chat.rcss" />` with the embedded stylesheet, as for the other HUD documents. The client adapter uses `RmlUiPort::chat`. Show/hide with `chat.visible`; an open Modern menu suppresses chat without changing `UiStateWindows::chat_hidden`. The fullscreen `chat-root` is click-through outside `chat-window`. Its document z-index is `0.5`: above HUD/quickbars (0), below inventory (1) and the menu (2).

| ID | Owner / contract |
| --- | --- |
| `chat-dock`, `chat-window`, `chat-title`, `chat-close` | `chat-dock` measures the preferred web placement. The host can narrow or lift `chat-window` to clear the quickbars, and uses `chat-compact` when the panel needs short tab labels. Queue `chat-close` to hide without clearing either history. |
| `chat-system`, `chat-game` | Independent RmlUi scroll containers. Use `set_markup_follow_end` on these containers themselves after a log/filter change; their child rows have channel classes and escaped text, not hit IDs. |
| `chat-tab-all`, `chat-tab-clan`, `chat-tab-party`, `chat-tab-whisper`, `chat-tab-discord` | Queue activations for the native filter/draft rules. `chat-selected` marks the active filter. `chat-tab-trade` is disabled decoration and is ignored by the adapter even if queued. |
| `chat-input`, `chat-send`, `chat-feedback` | `chat-input` is a styled box, **not** an RmlUi input. The adapter positions only the frameless egui `TextEdit` (`rmlui-chat-editor`) in its last rendered box. Queue `chat-send`; validation status goes into `chat-feedback`. |

The native adapter retains timestamps, the 100-line cap per history, the current display and send limits, and native Enter behavior. Drafts use the existing egui input, clipboard, and IME path; neither RmlUi nor the fallback chat window handles the same submission. Fresh Enter reopens a hidden chat and requests focus before its first layout. The editor uses the largest usable exposed piece of the field when covered by inventory or the collapsed launcher; if no piece fits, it gives up focus without clearing the draft. The histories remain available wherever the panel is exposed. Host text escaping must keep RmlUi binding delimiters such as `{{` literal as well as escaping tags and entities.

## Fidelity and validation

Based on `rosebrowser/client/gui/dialogs/templates/chatbox.html`, `style.less` (base chat at 5130 onward; `mobile.less` imported before `mobile-desktop-hud.less`), `mobile.less` (short windows), and `rosebrowser/client/gui/dialogs/chatbox.js`. The gradients/shadows and narrow scrollbar approximate the browser. The native panel keeps the preferred web position when there is room. At smaller sizes it uses the space beside or above the quickbars, taking the quest tracker into account. The title is static: manual drag, resize, and saved placement are deferred; there is no nonfunctional resize handle. Protocol and input behavior come from native chat, not the web-only Enter-mode or `/fps` settings.

After wiring the runtime, check with locally supplied chat events and input:

- At `1600×900`, expect a `450×300` panel with `10`-point left/bottom insets and roughly twice as much game history as system history. With both bars visible, check the clearances and hit boxes at `1280×720`, `1024×600` and `800×400`. The host abbreviates labels at an actual panel width at or below `392dp` (380dp inside padding and borders). Repeat at 2× UI scale.
- Populate both wells past capacity; switch tabs, scroll and drag each thumb independently, then add a line. Include a long unbroken string, Unicode, `<tag>`, `&`, and `{{literal}}`. System history must not change on a tab switch.
- Hide via the close control or menu; test fresh/held/modified Enter, empty Enter, paste and IME composition, and repeat with another egui editor or a modal open. Check that the retained draft is not sent by the opening press and that Trade stays disabled.
- Move inventory across part of the input, then across all of it. Check text/caret/selection clipping, inventory hit precedence, and that Send and the tabs still click where uncovered. Close inventory and verify the editor is usable again. Open the Modern menu and check that chat does not take clicks or focus.
