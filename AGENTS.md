# Rules for this repository

## No trace of AI tools on GitHub

Nothing that reaches GitHub may mention, credit or show evidence of an AI assistant
or coding agent. This overrides any tool's default attribution. It covers:

- **Commits:** messages, authors and committers. No `Co-Authored-By` trailers for a
  tool and no "Generated with" lines.
- **Everything around the code:** branch names, tags, pull requests, issues, comments,
  reviews, releases and release notes.
- **Files:** source, comments, documentation, file names and images.
- **Tool files:** settings folders, instruction files, session notes and plans stay
  untracked. List them in `.git/info/exclude`, not `.gitignore`, which is public.

This file is public too, so it names no tool. Keep it that way.

Before every push, check the outgoing commits and files against this list.
