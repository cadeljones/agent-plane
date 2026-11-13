const vscode = require("vscode");
const fs = require("fs");
const path = require("path");

const glossaries = new Map();
const underline = vscode.window.createTextEditorDecorationType({ textDecoration: "underline dotted" });

function findGlossaryFile(docPath) {
  const folder = vscode.workspace.getWorkspaceFolder(vscode.Uri.file(docPath));
  const stop = folder ? folder.uri.fsPath : path.parse(docPath).root;
  let dir = path.dirname(docPath);
  for (;;) {
    const candidate = path.join(dir, "GLOSSARY.md");
    if (fs.existsSync(candidate)) return candidate;
    if (dir === stop || dir === path.dirname(dir)) return null;
    dir = path.dirname(dir);
  }
}

function parseGlossary(file) {
  const lines = fs.readFileSync(file, "utf8").split(/\r?\n/);
  const terms = [];
  let current = null;
  lines.forEach((text, line) => {
    const label = /^\*\*([^*]+)\*\*$/.exec(text);
    if (label) {
      current = { term: label[1], line, body: [] };
      terms.push(current);
    } else if (current && text.trim()) {
      current.body.push(text.trim());
    }
  });
  terms.forEach((t) => (t.definition = t.body.join(" ")));
  const byKey = new Map(terms.map((t) => [t.term.toLowerCase(), t]));
  const alternation = terms
    .map((t) => t.term)
    .sort((a, b) => b.length - a.length)
    .map((t) => t.replace(/[.*+?^${}()|[\]\\]/g, "\\$&"))
    .join("|");
  const regex = terms.length ? new RegExp(`\\b(?:${alternation})(?:es|s)?\\b`, "gi") : null;
  return { file, mtime: fs.statSync(file).mtimeMs, terms, byKey, regex };
}

function glossaryFor(document) {
  if (document.languageId !== "markdown" || document.uri.scheme !== "file") return null;
  const file = findGlossaryFile(document.uri.fsPath);
  if (!file) return null;
  const cached = glossaries.get(file);
  const mtime = fs.statSync(file).mtimeMs;
  if (cached && cached.mtime === mtime) return cached;
  const parsed = parseGlossary(file);
  glossaries.set(file, parsed);
  return parsed;
}

function lookup(glossary, matched) {
  const key = matched.toLowerCase();
  return glossary.byKey.get(key) || glossary.byKey.get(key.replace(/es$/, "")) || glossary.byKey.get(key.replace(/s$/, ""));
}

function excludedRanges(text) {
  const ranges = [];
  const patterns = [/```[\s\S]*?```/g, /`[^`\n]*`/g, /\[[^\]\n]*\]\([^)\n]*\)/g, /<[^>\s]+>/g, /^#{1,6}\s.*$/gm];
  for (const pattern of patterns) {
    let m;
    while ((m = pattern.exec(text))) ranges.push([m.index, m.index + m[0].length]);
  }
  return ranges;
}

function occurrences(document) {
  const glossary = glossaryFor(document);
  if (!glossary || !glossary.regex) return [];
  const text = document.getText();
  const excluded = excludedRanges(text);
  const isGlossary = document.uri.fsPath === glossary.file;
  const found = [];
  let m;
  glossary.regex.lastIndex = 0;
  while ((m = glossary.regex.exec(text))) {
    const start = m.index;
    const end = start + m[0].length;
    if (excluded.some(([a, b]) => start < b && end > a)) continue;
    const entry = lookup(glossary, m[0]);
    if (!entry) continue;
    if (isGlossary && document.positionAt(start).line === entry.line) continue;
    found.push({ range: new vscode.Range(document.positionAt(start), document.positionAt(end)), entry, glossary });
  }
  return found;
}

function decorate(editor) {
  if (!editor || editor.document.languageId !== "markdown") return;
  editor.setDecorations(underline, occurrences(editor.document).map((o) => o.range));
}

function activate(context) {
  const selector = { language: "markdown", scheme: "file" };
  let timer;
  const refresh = () => {
    clearTimeout(timer);
    timer = setTimeout(() => vscode.window.visibleTextEditors.forEach(decorate), 150);
  };
  context.subscriptions.push(
    underline,
    vscode.languages.registerDocumentLinkProvider(selector, {
      provideDocumentLinks(document) {
        return occurrences(document).map((o) => {
          const link = new vscode.DocumentLink(o.range, vscode.Uri.file(o.glossary.file).with({ fragment: `L${o.entry.line + 1}` }));
          link.tooltip = `Go to definition of ${o.entry.term}`;
          return link;
        });
      }
    }),
    vscode.languages.registerHoverProvider(selector, {
      provideHover(document, position) {
        const hit = occurrences(document).find((o) => o.range.contains(position));
        if (!hit) return null;
        const md = new vscode.MarkdownString(`**${hit.entry.term}**\n\n${hit.entry.definition}`);
        return new vscode.Hover(md, hit.range);
      }
    }),
    vscode.window.onDidChangeActiveTextEditor(refresh),
    vscode.window.onDidChangeVisibleTextEditors(refresh),
    vscode.workspace.onDidChangeTextDocument((e) => e.document.languageId === "markdown" && refresh()),
    vscode.workspace.createFileSystemWatcher("**/GLOSSARY.md").onDidChange(refresh)
  );
  refresh();
}

function deactivate() {}

module.exports = { activate, deactivate };
