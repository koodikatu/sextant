---
name: run
description: Build and launch the Sextant desktop app to check a change in the real window, not only in tests. Use when asked to run, start or try the app.
---

# Run Sextant

1. Build: `cargo build -p sextant`. Fix build errors before launching.
2. Launch with a timeout so the session doesn't hang, and capture the output:

   ```sh
   timeout 10 ./target/debug/sextant > target/run.log 2>&1; echo "exit=$?"
   ```

   Exit code `124` means the app kept running until the timeout: it started fine. Any other code
   is a crash or a startup error. Read `target/run.log`.
3. You can't see the screen. Say what you verified (started, no errors in the log) and what the
   maintainer should check by eye (layout, focus, shortcuts).
4. On Linux, note whether the session is Wayland or X11 (`echo $XDG_SESSION_TYPE`) when reporting
   rendering or input issues; both must work.
