<!-- SPDX-License-Identifier: MIT -->
# Vendored mac-usernotifications

The baseline is the crates.io archive for version 0.3.1, commit
`5f63a95e317262761242efdde8abe1c1c4b0e819`, licensed MIT OR Apache-2.0.
Its SHA-256 is `08adbb1b9e11709f9ce628dd7471208e5dd3ad35a245dbc81e59a36dce3f3780`.

## Release completed and cancelled response registrations

In `src/send.rs`, the response future owns its guard and borrows the oneshot
receiver while it waits. Dropping the guard releases the request identifier
and closes the receiver. In `src/delegate.rs`, cleanup removes only the
matching sender. Registration checks for a cancelled receiver under the same
lock. Explicit delivered removal also completes its response waiter. The
`response_lifetime` tests exercise click, dismissal, removal, cancellation
and replacement without showing a notification.
