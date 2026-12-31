// Ground truth call graph for a TypeScript/JavaScript repository with the
// TypeScript compiler API.  usage: node tstruth.js <repo> > truth.json
// A global TypeScript is found with NODE_PATH="$(npm root -g)".
const ts = require('typescript');
const path = require('path');
const fs = require('fs');
const cp = require('child_process');

const root = path.resolve(process.argv[2]);
const name = path.basename(root);
const all = cp.execFileSync('git', ['-C', root, 'ls-files'], { encoding: 'utf8', maxBuffer: 1 << 26 })
  .split('\n').filter((f) => /\.(ts|tsx|js|jsx|mjs|cjs|mts|cts)$/.test(f) && !/(^|\/)(node_modules|dist)\//.test(f))
  .filter((f) => fs.existsSync(path.join(root, f)) && fs.statSync(path.join(root, f)).size < 1 << 20);

const options = {
  allowJs: true, checkJs: false, noEmit: true, target: ts.ScriptTarget.ESNext,
  module: ts.ModuleKind.ESNext, moduleResolution: ts.ModuleResolutionKind.Bundler,
  strict: true, skipLibCheck: true, jsx: ts.JsxEmit.Preserve, allowImportingTsExtensions: true,
  resolveJsonModule: true, types: [], baseUrl: root, customConditions: ['@zod/source'],
  lib: ['lib.es2023.d.ts', 'lib.dom.d.ts', 'lib.dom.iterable.d.ts'],
};
if (name === 'zod') {
  options.paths = { zod: ['packages/zod/src/index.ts'], 'zod/*': ['packages/zod/src/*/index.ts', 'packages/zod/src/*.ts'] };
} else if (name === 'trpc') {
  const cfg = ts.parseConfigFileTextToJson('t', fs.readFileSync(path.join(root, 'tsconfig.json'), 'utf8')).config;
  options.paths = cfg.compilerOptions.paths;
}
const program = ts.createProgram(all.map((f) => path.join(root, f)), options);
const checker = program.getTypeChecker();
const rel = (sf) => path.relative(root, sf.fileName).split(path.sep).join('/');
const wanted = new Set(all);
const sources = program.getSourceFiles().filter((sf) => wanted.has(rel(sf)) && !sf.fileName.endsWith('.d.ts'));
const lineOf = (sf, pos) => sf.getLineAndCharacterOfPosition(pos).line + 1;

const unwrap = (e) => {
  while (e && (ts.isParenthesizedExpression(e) || ts.isNonNullExpression(e) || ts.isAsExpression(e) ||
    ts.isSatisfiesExpression?.(e) || ts.isTypeAssertionExpression(e) ||
    (ts.isExpressionWithTypeArguments && ts.isExpressionWithTypeArguments(e)))) e = e.expression;
  return e;
};
const isFnExpr = (e) => { e = unwrap(e); return !!e && (ts.isArrowFunction(e) || ts.isFunctionExpression(e)); };

// Units -----------------------------------------------------------------
const units = [];
const unitOfNode = new Map(); // declaring node -> unit id
const spans = new Map(); // file -> [{s,e,id}]
function addUnit(node, body, nameNode, nm, parent, kind, sf) {
  const id = units.length;
  const file = rel(sf);
  const u = { id, file, line: lineOf(sf, nameNode.getStart(sf)), start: lineOf(sf, node.getStart(sf)), end: lineOf(sf, node.getEnd()), name: nm, parent, kind };
  units.push(u);
  unitOfNode.set(node, id);
  if (body) unitOfNode.set(body, id);
  if (!spans.has(file)) spans.set(file, []);
  spans.get(file).push({ s: node.getStart(sf), e: node.getEnd(), id });
  return id;
}
const textOf = (n) => (n && (ts.isIdentifier(n) || ts.isPrivateIdentifier(n) || ts.isStringLiteral(n)) ? n.text : '');
const classNameOf = (cls) => cls.name?.text || (ts.isVariableDeclaration(cls.parent) ? textOf(cls.parent.name) : '');
for (const sf of sources) {
  const visit = (n) => {
    if (ts.isFunctionDeclaration(n) && n.body && n.name) addUnit(n, null, n.name, n.name.text, '', 'func', sf);
    else if ((ts.isMethodDeclaration(n) || ts.isGetAccessorDeclaration(n) || ts.isSetAccessorDeclaration(n)) && n.body && ts.isClassLike(n.parent) && textOf(n.name)) {
      addUnit(n, null, n.name, textOf(n.name), classNameOf(n.parent), ts.isMethodDeclaration(n) ? 'method' : 'prop', sf);
    } else if (ts.isConstructorDeclaration(n) && n.body) addUnit(n, null, n, 'constructor', classNameOf(n.parent), 'ctor', sf);
    else if (ts.isVariableDeclaration(n) && ts.isIdentifier(n.name) && n.initializer && isFnExpr(n.initializer)) {
      addUnit(n, unwrap(n.initializer), n.name, n.name.text, '', 'func', sf);
    } else if (ts.isPropertyDeclaration(n) && n.initializer && isFnExpr(n.initializer) && textOf(n.name)) {
      addUnit(n, unwrap(n.initializer), n.name, textOf(n.name), classNameOf(n.parent), 'method', sf);
    } else if (ts.isBinaryExpression(n) && n.operatorToken.kind === ts.SyntaxKind.EqualsToken && ts.isPropertyAccessExpression(n.left) && isFnExpr(n.right)) {
      const parent = n.left.expression.getText(sf).replace(/\.prototype$/, '');
      if (parent === 'module' && n.left.name.text === 'exports') {
        // `module.exports = function name` is known by the function's name;
        // an anonymous one has none to ask about.
        const fn = unwrap(n.right);
        if (fn.name) addUnit(n, fn, fn.name, fn.name.text, '', 'func', sf);
      } else addUnit(n, unwrap(n.right), n.left.name, n.left.name.text, parent, 'assigned', sf);
    }
    ts.forEachChild(n, visit);
  };
  visit(sf);
}
function enclosing(sf, pos) {
  let best = -1, size = Infinity;
  for (const s of spans.get(rel(sf)) || []) if (s.s <= pos && pos < s.e && s.e - s.s < size) { best = s.id; size = s.e - s.s; }
  return best;
}

// Resolution ------------------------------------------------------------
const deref = (sym) => (sym && sym.flags & ts.SymbolFlags.Alias ? checker.getAliasedSymbol(sym) : sym);
function implementationOf(decl) {
  // An overload signature stands for the implementation next to it.
  if (!decl.name || !decl.parent) return undefined;
  const siblings = decl.parent.members || decl.parent.statements;
  return siblings?.find((s) => s.kind === decl.kind && s.body && s.name && textOf(s.name) === textOf(decl.name));
}
function unitsFor(decl, seen = new Set()) {
  if (!decl || seen.has(decl)) return [];
  seen.add(decl);
  if (unitOfNode.has(decl)) return [unitOfNode.get(decl)];
  if ((ts.isFunctionDeclaration(decl) || ts.isMethodDeclaration(decl)) && !decl.body) {
    const impl = implementationOf(decl);
    return impl && unitOfNode.has(impl) ? [unitOfNode.get(impl)] : [];
  }
  // `x.y = function` declarations surface as the property access or the value.
  if (ts.isPropertyAccessExpression(decl) && ts.isBinaryExpression(decl.parent) && unitOfNode.has(decl.parent)) return [unitOfNode.get(decl.parent)];
  if (decl.parent && ts.isBinaryExpression(decl.parent) && unitOfNode.has(decl.parent)) return [unitOfNode.get(decl.parent)];
  let value;
  if (ts.isVariableDeclaration(decl) || ts.isPropertyAssignment(decl) || ts.isPropertyDeclaration(decl)) value = decl.initializer;
  else if (ts.isBinaryExpression(decl)) value = decl.right;
  else if (ts.isExportAssignment(decl)) value = decl.expression;
  else if (ts.isShorthandPropertyAssignment(decl)) {
    const s = deref(checker.getShorthandAssignmentValueSymbol(decl));
    return (s?.declarations || []).flatMap((d) => unitsFor(d, seen));
  } else if (ts.isBindingElement(decl)) {
    const t = checker.getTypeAtLocation(decl.name);
    return t.getCallSignatures().flatMap((s) => (s.declaration ? unitsFor(s.declaration, seen) : []));
  }
  if (value) {
    value = unwrap(value);
    if (unitOfNode.has(value)) return [unitOfNode.get(value)];
    if (ts.isIdentifier(value) || ts.isPropertyAccessExpression(value)) {
      const s = deref(checker.getSymbolAtLocation(ts.isIdentifier(value) ? value : value.name));
      return (s?.declarations || []).flatMap((d) => unitsFor(d, seen));
    }
  }
  return [];
}

// Classes by the interfaces and base classes they name, for dispatch.
const subtypes = new Map(); // declaration node -> [class nodes]
for (const sf of sources) {
  const visit = (n) => {
    if (ts.isClassLike(n)) {
      for (const h of n.heritageClauses || []) for (const t of h.types) {
        const s = deref(checker.getSymbolAtLocation(ts.isPropertyAccessExpression(t.expression) ? t.expression.name : t.expression));
        for (const d of s?.declarations || []) { if (!subtypes.has(d)) subtypes.set(d, []); subtypes.get(d).push(n); }
      }
    }
    ts.forEachChild(n, visit);
  };
  visit(sf);
}
function overriders(typeDecl, member, seen = new Set()) {
  const out = [];
  for (const c of subtypes.get(typeDecl) || []) {
    if (seen.has(c)) continue;
    seen.add(c);
    for (const m of c.members) if (textOf(m.name) === member && unitOfNode.has(m)) out.push(unitOfNode.get(m));
    out.push(...overriders(c, member, seen));
  }
  return out;
}

// Names that certainly come from outside the repository.
function fromOutside(expr) {
  let e = unwrap(expr);
  while (e && (ts.isPropertyAccessExpression(e) || ts.isCallExpression(e))) e = unwrap(e.expression);
  if (!e || !ts.isIdentifier(e)) return false;
  const s = checker.getSymbolAtLocation(e);
  if (!s) return true; // an undeclared global such as describe or it
  return (s.declarations || []).some((d) => {
    let spec;
    if (ts.isImportSpecifier(d)) spec = d.parent.parent.parent.moduleSpecifier;
    else if (ts.isNamespaceImport(d)) spec = d.parent.parent.moduleSpecifier;
    else if (ts.isImportClause(d)) spec = d.parent.moduleSpecifier;
    else if (ts.isBindingElement(d) || ts.isVariableDeclaration(d)) {
      let v = d;
      while (ts.isBindingElement(v)) v = v.parent.parent;
      const i = v.initializer;
      if (i && ts.isCallExpression(i) && i.expression.getText() === 'require') spec = i.arguments[0];
    }
    if (!spec || !ts.isStringLiteralLike(spec)) return false;
    const m = spec.text;
    return !m.startsWith('.') && !/^(zod|@trpc\/|fastify$)/.test(m);
  });
}

function calleeName(e) {
  e = unwrap(e);
  if (!e) return undefined;
  if (ts.isIdentifier(e)) return e;
  if (ts.isPropertyAccessExpression(e)) return e.name;
  if (ts.isElementAccessExpression(e) && ts.isStringLiteralLike(e.argumentExpression)) return e.argumentExpression;
  return undefined;
}

const calls = new Map();
const unknown = new Map();
const handled = new Set();
const add = (t, c, sf, pos, k, d, x = false) => {
  const e = { t, c, f: rel(sf), l: lineOf(sf, pos), k, d, x };
  calls.set(`${t}|${c}|${e.f}|${e.l}|${k}|${d}`, e);
};
const addUnknown = (nm, sf, pos) => {
  const u = { name: nm, c: enclosing(sf, pos), f: rel(sf), l: lineOf(sf, pos) };
  unknown.set(`${nm}|${u.f}|${u.l}`, u);
};

function resolve(node, nameNode, sf, kind) {
  handled.add(nameNode);
  const pos = nameNode.getStart(sf);
  const caller = enclosing(sf, pos);
  const nm = nameNode.text;
  let targets = [];
  let memberDecls = []; // interface or base members the call goes through
  if (kind === 'call' && node) {
    let sig;
    try { sig = checker.getResolvedSignature(node); } catch { sig = undefined; }
    const d = sig?.declaration;
    if (d && !ts.isJSDocSignature?.(d)) {
      if (ts.isMethodSignature(d)) memberDecls.push(d);
      else if (ts.isFunctionTypeNode(d) && d.parent && ts.isPropertySignature(d.parent)) memberDecls.push(d.parent);
      else if (ts.isConstructorDeclaration(d)) targets = [];
      else targets = unitsFor(d);
    }
  }
  let sym = checker.getSymbolAtLocation(nameNode);
  if (nameNode.parent && ts.isShorthandPropertyAssignment(nameNode.parent)) sym = checker.getShorthandAssignmentValueSymbol(nameNode.parent);
  sym = deref(sym);
  const decls = sym?.declarations || [];
  if (!targets.length) targets = decls.flatMap((d) => unitsFor(d));
  for (const d of decls) if (ts.isMethodSignature(d) || ts.isPropertySignature(d)) memberDecls.push(d);
  // A call to an abstract method may run any override of it.
  for (const d of decls) {
    if (ts.isMethodDeclaration(d) && !d.body && ts.isClassLike(d.parent)) for (const o of overriders(d.parent, nm)) add(o, caller, sf, pos, kind, true);
  }
  targets = [...new Set(targets)].filter((t) => units[t].kind !== 'ctor');
  if (targets.length) {
    for (const t of targets) {
      // A declaration naming itself (`x.y = function`) is not a use.
      add(t, caller, sf, pos, kind, false);
      const u = units[t];
      if (u.kind === 'method') {
        for (const d of decls) if (ts.isClassLike(d.parent)) for (const o of overriders(d.parent, nm)) if (o !== t) add(o, caller, sf, pos, kind, true);
      }
    }
    return;
  }
  if (memberDecls.length) {
    let found = 0;
    for (const d of memberDecls) {
      let owner = d.parent;
      while (owner && !ts.isInterfaceDeclaration(owner) && !ts.isTypeAliasDeclaration(owner) && !ts.isSourceFile(owner)) owner = owner.parent;
      if (owner && !ts.isSourceFile(owner)) for (const o of overriders(owner, nm)) { add(o, caller, sf, pos, kind, true, !wanted.has(rel(d.getSourceFile()))); found++; }
    }
    // An implementation that does not say `implements` cannot be ruled in or
    // out, unless the member is declared by the language or a library.
    const local = memberDecls.some((d) => wanted.has(rel(d.getSourceFile())));
    if (!found && kind === 'call' && local) addUnknown(nm, sf, pos);
    return;
  }
  if (kind !== 'call') return;
  if (node && node.expression && fromOutside(node.expression)) return;
  if (sym && decls.length && decls.every((d) => !wanted.has(rel(d.getSourceFile())))) return;
  if (!sym) return addUnknown(nm, sf, pos);
  const type = checker.getTypeAtLocation(nameNode);
  if (type.flags & (ts.TypeFlags.Any | ts.TypeFlags.Unknown)) addUnknown(nm, sf, pos);
}

for (const sf of sources) {
  const visit = (n) => {
    if (ts.isCallExpression(n) || ts.isNewExpression(n)) {
      const id = calleeName(n.expression);
      if (id && !(ts.isIdentifier(id) && id.text === 'require')) resolve(n, id, sf, 'call');
    } else if (ts.isTaggedTemplateExpression(n)) {
      const id = calleeName(n.tag);
      if (id) resolve(n, id, sf, 'call');
    } else if (ts.isDecorator(n)) {
      const id = calleeName(n.expression);
      if (id) resolve(undefined, id, sf, 'call');
    } else if (ts.isJsxOpeningElement(n) || ts.isJsxSelfClosingElement(n)) {
      const id = calleeName(n.tagName);
      if (id && !/^[a-z]/.test(id.text)) resolve(n, id, sf, 'call');
    }
    ts.forEachChild(n, visit);
  };
  visit(sf);
}
// Uses that are not calls: callbacks, re-assignments, shorthand properties.
for (const sf of sources) {
  const visit = (n) => {
    if (ts.isImportDeclaration(n) || ts.isExportDeclaration(n) || ts.isTypeNode(n) && !ts.isExpressionWithTypeArguments(n)) return;
    if (ts.isIdentifier(n) && !handled.has(n)) {
      const p = n.parent;
      const declares = p && p.name === n && !ts.isShorthandPropertyAssignment(p) && !ts.isPropertyAccessExpression(p);
      const assigned = p && ts.isPropertyAccessExpression(p) && p.name === n && ts.isBinaryExpression(p.parent) && p.parent.left === p;
      if (!declares && !assigned && !(p && ts.isBindingElement(p))) resolve(undefined, n, sf, 'ref');
    }
    ts.forEachChild(n, visit);
  };
  visit(sf);
}

process.stdout.write(JSON.stringify({
  lang: 'ts', files: sources.map(rel).sort(), skipped: all.filter((f) => !sources.some((s) => rel(s) === f)),
  units, calls: [...calls.values()], unknown: [...unknown.values()], stats: {},
}));
