# Desktop accessibility

Oxreact 0.6 connects each native window to the operating system's accessibility API. A packaged application uses the same DOM and React event handlers for assistive actions as it uses for other input. Authors can give a control its role, name, state and keyboard behavior in the application markup.

## Authoring accessible controls

Use a button for a command, a link with an `href` for navigation, and a label associated with each form field. Give dialogs an accessible name, move focus inside when they open and restore focus to their trigger on dismissal. For a custom control, keep its ARIA state in sync with its actual behavior. For example, set `aria-expanded` when the panel opens and update it when Escape closes the panel.

## How the window tree is built

Each native window exposes one tree when accessibility is active. The window node carries the native title and updates even if only that title changes. The document beneath it carries its own page title. A reader can follow a same-origin iframe to the focused control in its document. A React portal appears where its DOM renders. Slotted content follows the order in the shadow tree. Scrolling changes the reported position of a control, and content outside the viewport stays available for navigation.

The tree uses each document's layout. It omits inert subtrees and content hidden by `display: none`. A descendant that restores `visibility: visible` can appear under a hidden ancestor. Move focus out of a subtree before applying `aria-hidden="true"`. Oxreact keeps a focused descendant exposed while focus remains there.

Text inputs and textareas expose their displayed value, caret and selection, including backward selections across wrapped lines. Text runs use the same shaping data as the editor for mixed-direction text and character boundaries. Password fields expose masked text. During IME composition the displayed text and caret include the provisional edit.

## HTML and ARIA support

A native element supplies its implicit role. Oxreact reads an explicit `role` list in order and uses the first supported role, subject to its context. Keep an interactive custom control focusable and implement the input behavior its role implies.

Role context matters. For example, when a list is presentational, its direct items lose their implicit list-item role while their content stays available. Under a presentational table, native rows and cells become generic containers. An explicit `option`, `listitem` or `treeitem` on a custom element needs an appropriate accessible parent, which can come from `aria-owns`.

| What the reader needs | What to put in the app |
| --- | --- |
| A name and a description | Associate a field with a `label` using `for` and `id` or wrap it in the label. Use `aria-labelledby` for visible naming text, or `aria-label` for an icon-only button. A valid `aria-labelledby` reference takes precedence over `aria-label`. Reference instructions by ID with `aria-describedby`, or supply the text in `aria-description`. |
| Control state and value | Native form controls supply their current state and value. Custom controls can expose `aria-checked`, `aria-pressed` (including `mixed`), `aria-selected`, `aria-expanded`, `aria-required`, `aria-invalid`, `aria-disabled` and `aria-readonly`. Range controls can supply numeric bounds and a value through `aria-valuemin`, `aria-valuemax` and `aria-valuenow`, plus a text equivalent of the value through `aria-valuetext`. |
| Reading order and navigation | Use headings, landmarks, lists and tables. Headings expose their level. Tables expose rows, header roles, row and column indices and cell spans. With `aria-owns`, unlisted children keep their order and the listed children follow in the order of the IDs. |
| Focus in a composite control | Keep DOM focus on the composite when using `aria-activedescendant`, and update the ID as the user moves between items. Use `aria-controls` to identify the panel or list a control operates. |
| Dialogs and status messages | Use `aria-labelledby` to name a dialog from its visible heading. Opening a native dialog with `showModal()` limits accessibility to the topmost modal in that document. An ARIA dialog with `aria-modal="true"` exposes the modal property. Background controls stay exposed until the app makes them inert or hidden. `status` and `log` default to polite live regions, and `alert` defaults to assertive. The tree also carries `aria-live`, `aria-atomic` and `aria-busy`. See [Windows, menus and announcements](#windows-menus-and-announcements) for native delivery. |

ID references resolve in the element's document or shadow tree. Multiple referenced labels contribute text in the order listed. A directly referenced hidden label can supply a name even though a reader cannot navigate to that label. Button and disclosure summary text, image `alt`, fieldset legends, table captions and generated CSS text can also contribute names. Use `aria-labelledby` when a control's name comes from text outside its DOM subtree. Give a text field a persistent label even when it has a placeholder.

For a reproducible inspection, request `a11y.dump` with empty parameters on a test-control connection. It reports roles, names, states, relationships, supported actions and bounds in window CSS pixels. The top-level `focus` is a node ID. A field's `selection` records its anchor and focus as positions within text runs. Without an active adapter the dump builds a one-shot snapshot with temporary IDs. Use `authorId` (the DOM element's `id`) to find a control again across snapshots. If the debugger has paused the document, resume it before requesting a fresh dump.

## Responding to assistive actions

Screen readers can request focus or invoke a control directly. Put activation behavior on the control's ordinary click handler. A checkbox or radio button uses its DOM activation behavior, including cancellation. Focusable descendants inherit `aria-disabled="true"` from a group. An explicit `aria-disabled="false"` on a descendant overrides that inherited state. An otherwise visible disabled control stays in the tree and ignores activation.

Requests are checked again before dispatch. For example, hiding an iframe while a click is queued prevents the click from reaching the old control. Closing a window or deactivating its accessibility session also retires queued requests. A selection request is discarded if intervening edits or reflow have invalidated its text positions.

A whole-field accessibility value write follows Chromium's native setter. A changed text value produces `input` and `change`. Replacing selected text follows the editing path and starts with cancelable `beforeinput`. Range and number controls apply their own minimum, maximum and step. A custom slider or spinbutton should handle the corresponding arrow keys and publish its new value.

Assistive tools can also select a range or move the caret in a text field, including a read-only field. A focus handler can read the new range immediately. A changed selection queues trusted `selectionchange` and `select` events and leaves the field value intact.

Linux AT-SPI counts Unicode code points, and its range end is exclusive. In `A😀e\u0301\nBC` (an e with a combining acute accent, followed by a newline), selecting `[1, 5)` includes the emoji, accented e and newline. Oxreact returns those same bounds from `GetSelection`. The equivalent DOM range is `[1, 6)` because the emoji occupies two UTF-16 code units. Chromium 159 also selects through the newline and puts the AT-SPI caret at 5, but its Linux selection getter converts the offsets from UTF-16 twice and reports `[1, 4)`. Oxreact keeps the endpoint at 5 so reading the returned range yields the selected text, including the newline. [AT-SPI text ranges](https://gnome.pages.gitlab.gnome.org/at-spi2-core/libatspi/method.Text.get_text.html) · [Chromium 159 selection getter](https://github.com/chromium/chromium/blob/159.0.8154.6/ui/accessibility/platform/ax_platform_node_auralinux.cc#L4993-L5060)

Disclosure, scrolling and context-menu requests act on the requested element. Implement a custom context menu on `contextmenu` and make its commands keyboard accessible. An HTML `select` has closed-control selection and keyboard behavior. Oxreact 0.6 has no desktop picker for the open control.

## Windows, menus and announcements

| Desktop | Native interface | When a window supplies its tree |
| --- | --- | --- |
| Linux | AT-SPI over the accessibility bus | While accessibility is active. The window releases the tree when the bus reports deactivation. |
| macOS | NSAccessibility, queried through AXUIElement | From the first accessibility request until the window closes. |
| Windows | UI Automation | From the first accessibility request until the window closes. Inspection tools can also make that request. |

Linux draws the application menu in the window. macOS and Windows supply native menus. Test the menu with the same reader as the document, including opening a submenu, activating a command and dismissing it with Escape.

For status messages, update an existing live region. The adapter derives announcements from changes in its tree. With the Linux adapter, adding a named polite status or changing its accessible name produces an announcement. Republishing that same name or removing the status alone produces none. Oxreact 0.6 cannot guarantee fine-grained filtering of additions, text changes and removals through `aria-relevant`. Check the actual announcement with the target reader.

## Checking a packaged app

Start a normally packaged build and use Orca on Linux, VoiceOver on macOS, or Narrator or NVDA on Windows. Navigate by heading and control, activate a button, edit a field, and open and dismiss a dialog. Check where focus lands after each action. With two windows open, check the title and focused control in each. Listen to a live status update as well as inspecting its text.

| Reader | Try in your app |
| --- | --- |
| Orca | In browse mode, use H to move to a heading. Tab to a control, activate it and listen for focus and state changes. [Orca navigation](https://gnome.pages.gitlab.gnome.org/orca/help/features_reading_documents_structural_navigation.html) |
| VoiceOver | Use Control+Option+U to open the rotor. Find a heading or link, jump to it, then activate a control with Control+Option+Space. [VoiceOver rotor](https://support.apple.com/guide/voiceover/voiceover-rotor-mchlp2719/mac) |
| Narrator | Use Narrator+Space to toggle scan mode. Use H for a heading or B for a button, then use Enter to activate. [Narrator scan mode](https://support.microsoft.com/en-us/accessibility/windows/narrator/chapter-3-using-scan-mode) |
| NVDA | Try NVDA+F7 for the elements list. Use NVDA+Space to switch between browse and focus modes in a supported document. [NVDA user guide](https://download.nvaccess.org/documentation/userGuide.html#BrowseMode) |

The native checks package a fixture and inspect it through the OS. From a checkout with the npm dependencies installed, build the DOM with `npm run build --workspace @oxreact/dom`, then build the two debug binaries with `cargo build --locked --bin oxreact --bin oxreact-runtime`. Set `OXREACT_WINDOW_TESTS=1` for the check. On Linux run `python tests/a11y/platform/linux.py` in a graphical session with Python GI and AT-SPI available. Add `--x11` to select X11 or `--chromium` for the reference browser. Use `--events` to select text, move the caret and listen for focus and live updates while opening and closing a second window. To check the Linux shipping binary, build `cargo build --locked --profile dist -p oxreact-host --bin oxreact-runtime` and add `--dist` to the driver command. The driver verifies that the packaged executable rejects test control before launching that same executable for AT-SPI. On macOS and Windows run `node tests/a11y/platform/native.mjs` in an unlocked desktop session. The macOS client needs Accessibility permission for the invoking tool. The drivers report missing prerequisites separately from failed assertions.
