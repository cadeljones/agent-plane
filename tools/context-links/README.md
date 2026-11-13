# Context Links

A VS Code extension, kept in this repository, that links Markdown prose to the terms in GLOSSARY.md.

For any Markdown file, it finds the nearest `GLOSSARY.md` up the directory tree, stopping at the workspace root. Each standalone bold label (`**Term**`) in that file is a term. Every occurrence of a term in the Markdown file gets a dotted underline, a hover showing the definition, and a link to the label. Plurals ending in `s` or `es` match too.

Matches are skipped inside fenced code, inline code, existing links, autolinks, and headings.

## Install

```fish
cd tools/context-links; npx -y @vscode/vsce package
code --install-extension context-links-0.1.0.vsix
```

Reload the window after installing.
