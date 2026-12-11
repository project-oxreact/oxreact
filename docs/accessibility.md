# Desktop accessibility

Oxreact 0.6 connects each native window to the operating system's accessibility API. A packaged application uses the same DOM and React event handlers for assistive actions as it uses for other input. Authors can give a control its role, name, state and keyboard behavior in the application markup.

## Authoring accessible controls

Use a button for a command, a link with an `href` for navigation, and a label associated with each form field. Give dialogs an accessible name, move focus inside when they open and restore focus to their trigger on dismissal. For a custom control, keep its ARIA state in sync with its actual behavior. For example, set `aria-expanded` when the panel opens and update it when Escape closes the panel.

<!-- The semantic tree and ARIA coverage sections belong here. -->

## Responding to assistive actions

Screen readers can request focus or invoke a control directly. Put activation behavior on the control's ordinary click handler. A checkbox or radio button uses its DOM activation behavior, including cancellation. A disabled control should remain discoverable with its disabled state and ignore activation.

A whole-field accessibility value write follows Chromium's native setter. A changed text value produces `input` and `change`. Replacing selected text follows the editing path and starts with cancelable `beforeinput`. Range and number controls apply their own minimum, maximum and step. A custom slider or spinbutton should handle the corresponding arrow keys and publish its new value.

Assistive tools can also select a range or move the caret in a text field, including a read-only field. A focus handler can read the new range immediately. A changed selection queues trusted `selectionchange` and `select` events and leaves the field value intact.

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

The repository's native checks use the same packaging path. Build both debug binaries first with `cargo build --locked --bin oxreact --bin oxreact-runtime`. Set `OXREACT_WINDOW_TESTS=1` for the check. On Linux run `python tests/a11y/platform/linux.py` in a graphical session with Python GI and AT-SPI available. Add `--x11` to select X11 or `--chromium` for the reference browser. Use `--events` to select text, move the caret and listen for focus and live updates while opening and closing a second window. To check the Linux shipping binary, build `cargo build --locked --profile dist -p oxreact-host --bin oxreact-runtime` and add `--dist` to the driver command. The driver verifies that the packaged executable rejects test control before launching that same executable for AT-SPI. On macOS and Windows run `node tests/a11y/platform/native.mjs` in an unlocked desktop session. The macOS client needs Accessibility permission for the invoking tool. The drivers report missing prerequisites separately from failed assertions.
