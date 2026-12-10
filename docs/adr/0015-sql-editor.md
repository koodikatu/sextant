# ADR 0015: The SQL editor builds on gpui-kit's code editor, highlighted by our own PostgreSQL lexer

- Status: accepted
- Date: 2026-12-09

## Context

The SQL editor (#18) needs multi-line editing with multiple cursors, find and replace, undo and
redo, and syntax highlighting that is right for PostgreSQL: strings in all their forms
(`'...'`, `E'...'` with backslash escapes, `U&'...'`, `B'...'`, `X'...'`), dollar quotes
(`$$...$$`, `$tag$...$tag$`), nested block comments, quoted identifiers, keywords and numbers.
A keystroke must reach the screen in under 16 ms on a 10,000-line script (rules §2).

Two decisions had to be made: what does the editing, and what does the highlighting.

For editing, the options were writing an editor on gpui's text primitives, or using the code
editor that gpui-kit ships (ADR 0005), `EditorState`. gpui-kit's editor already has multiple
cursors, find and replace, undo and redo, line numbers, soft wrap and a rope-backed buffer, and
its actions go through gpui's keymap, so they can be listed in the command palette and rebound
like ours.

For highlighting, gpui-kit's editor takes either tree-sitter grammars (behind its `tree-sitter`
feature) or any implementation of its `InputHighlighter` trait. The tree-sitter SQL grammars
that exist are generic SQL: they don't know dollar quotes with tags, nested comments, `E''`
escapes or `U&` strings the way PostgreSQL does, they would add a C build to every platform,
and a grammar can't be checked against the server. DBeaver highlights with a generic
rule-based scanner and gets several of these wrong, for example a `'` inside a dollar-quoted
function body.

## Decision

- **Editing is gpui-kit's `EditorState`.** `SqlEditor` (`crates/ui/src/sql_editor.rs`) wraps it
  with what a SQL script needs: a file, unsaved-change tracking, saving and opening, and line
  comments. gpui-kit's editing actions (undo, redo, cut, copy, paste, select all, find, replace,
  add cursor above and below, indent, outdent) are registered as Sextant commands, so the
  palette lists them and the keymap file can rebind them; our default shortcuts replace
  gpui-kit's.
- **A PostgreSQL lexer in the `pg` crate**, `sextant_pg::lexer`, follows the server's lexical
  rules (`scan.l`) with `standard_conforming_strings` on. It is a plain function from text to
  tokens with no UI or driver dependency, so the editor, the statement splitter and later
  autocompletion can share it. Its keyword list is the union of the key words of every
  supported PostgreSQL major. An integration test checks, against a real server of every
  supported major, that the list contains every key word the server reports and that literals
  end exactly where the server ends them.
- **The highlighter** (`crates/ui/src/sql_editor/highlight.rs`) implements `InputHighlighter`
  on that lexer. It keeps the tokens of the whole buffer and, on each edit, lexes again only from
  the first token whose lexing read the edited text (the lexer reports, for each token, how far
  into the text it looked) until the new tokens line up with the old ones again, then shifts
  the rest. A property test checks that this always gives the same tokens as lexing everything.
  Dollar-quoted bodies of `CREATE FUNCTION ... AS` and `DO` in SQL or PL/pgSQL are highlighted
  as code; other dollar-quoted strings are strings.
- **Colors come from the theme** (ADR 0006): the theme sets gpui-kit's highlight style from the
  syntax tokens, by the names the highlighter gives each kind of token.
- gpui-kit's `tree-sitter` feature stays off.

## Consequences

- Highlighting is right for PostgreSQL's literals and comments, verified against real servers,
  with no C toolchain or grammar files to ship.
- Typing re-lexes a few tokens. Measured with `cargo bench -p sextant-ui --bench editor` on a
  10,000-line script: a keystroke to the next frame takes about 3.4 ms, re-highlighting after a
  typed letter about 0.06 ms, the worst-case edit (a quote that changes the rest of the script)
  about 1.2 ms, and lexing the whole script when it is opened about 3 ms.
- The lexer knows no grammar: a key word used as a column name (`name`, `type`) is highlighted
  as a key word, as in most SQL editors. Words qualified with a dot (`t.name`) are not.
- PL/pgSQL-only words (`RAISE`, `PERFORM`, `ELSIF`) are not key words of the server's SQL
  grammar. They are highlighted as key words only in PL/pgSQL bodies (`LANGUAGE plpgsql`, and
  `DO` blocks that name no other language), from a second list in the lexer: the union of
  PL/pgSQL's key word lists of every supported major. The server has no function that lists
  them, so an integration test runs PL/pgSQL that uses every one of them on each supported
  major instead.
- Editing behavior (cursor movement, search, undo grouping) is gpui-kit's. Changes we need
  there go upstream, or into `third_party/` per the rules.
- The statement splitter from #17 still has its own small lexer; moving it onto
  `sextant_pg::lexer` is a follow-up.
