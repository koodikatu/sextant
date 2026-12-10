# ADR 0025: Asking before a macOS system quit

- Status: accepted
- Date: 2026-12-10

## Context

Sextant's Quit command asks before unsaved editors and changes not applied are lost, and warns
before open transactions are rolled back (`sextant_ui::confirm_quit`). On macOS a quit can also
come from the system: the Dock menu's Quit, logging out, shutting down, an AppleScript `quit`.
All of them call `NSApplication terminate:`, which asks the app delegate's
`applicationShouldTerminate:` whether the app may terminate. The answer is "now", "cancel" or
"later" (`NSTerminateLater`), in which case the app replies with
`replyToApplicationShouldTerminate:` once it has decided, and macOS waits, running the app in its
modal panel run loop mode.

The gpui release that gpui-kit 0.13.0 pins (gpui-pre 0.3.16) implements only
`applicationWillTerminate:`, which runs once quitting is decided. Neither gpui nor gpui-kit offers
another way to answer, so Sextant quit from the Dock without asking (#131).

## Decision

- **The macOS platform crate is patched** (`third_party/gpui-pre-macos`, documented in
  `third_party/README.md`). The patch adds `applicationShouldTerminate:` and two functions:
  `on_should_terminate` sets the callback that answers, and `reply_to_should_terminate` sends the
  later reply. It changes only the macOS crate: the callback is a free function rather than a
  method of gpui's `Platform` trait, so `gpui-pre` and its other platforms stay as released. The
  `unsafe` code it needs stays in the patched crate; Sextant's crates still forbid it.
- **The app's own quits are not asked about again.** `Platform::quit` is called once Sextant has
  decided, so the patch answers "now" to the `terminate:` it sends. If a later reply is pending
  when the app quits (the user confirmed the Quit command meanwhile), it replies "terminate"
  instead of sending another `terminate:`.
- **Nothing to ask means "now".** `sextant_ui::system_quit::answer` runs `confirm_quit`. When it
  quits before returning, nothing needed asking and the answer is "now", so a logout or shutdown is
  never delayed. Otherwise the answer is "later", never "cancel": the questions show in the window
  and their answer becomes the reply.
- **A question that can't lead to quitting replies "don't quit".** `confirm_quit` drops what it
  would run to quit when the user cancels a question or chooses to review changes not applied,
  and when the question goes away unanswered. `answer` treats that drop as the reply "don't
  quit", so macOS is not left waiting, without threading a cancel callback through every
  question. Tests cover each question's cancel and confirm answers.

## Consequences

- The patched crate must move with every gpui-kit upgrade (ADR 0005), to the gpui release the new
  gpui-kit pins. Once gpui offers a should-terminate hook, the patch goes away.
- A system quit can't be sent on the test platform, so the macOS path (the delegate, the reply,
  and the questions taking input while macOS waits) is checked by hand on macOS; the steps are in
  the PR. The answers themselves are tested headlessly on every platform.
- A second system quit while the first one's reply is pending is answered by that reply, without
  asking again.
- The macOS menu bar's Quit item is not covered: Sextant sets no app menus yet.
