#!/usr/bin/env sh
# PostToolUse hook: formats a Rust file right after Claude writes or edits it, with the pinned
# toolchain's rustfmt. Vendored code in third_party/ is never reformatted.
command -v jq >/dev/null 2>&1 || exit 0
file=$(jq -r '.tool_response.filePath // .tool_input.file_path // empty')
case "$file" in
  */third_party/*) exit 0 ;;
  *.rs) ;;
  *) exit 0 ;;
esac
[ -f "$file" ] || exit 0
# Run from the project root so rustup picks the toolchain from rust-toolchain.toml.
cd "${CLAUDE_PROJECT_DIR:-.}" || exit 0
exec rustfmt --edition 2024 "$file"
