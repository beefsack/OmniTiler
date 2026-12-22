// Positional QV4 used-before-declaration checker for emitted bundles.
// Models Codegen.referenceForName in qv4codegen.cpp: a reference to a
// pattern binding declared later in the text warns at compile time,
// including deferred references inside hoisted functions. This is not
// TypeScript's TDZ diagnostic (TS2448/TS2454); the checker only
// resolves names. This models Qt 6.12.0, where the runtime doesn't warn
// for forward references to functions, classes, parameters, or host globals.
import { SyntaxKind } from "typescript/unstable/ast";
import { API } from "typescript/unstable/sync";

const kindName = (kind) => SyntaxKind[kind] ?? String(kind);

function isReference(id) {
    const p = id.parent;
    if (!p) return false;
    switch (kindName(p.kind)) {
        case "VariableDeclaration": case "Parameter": return id !== p.name;
        case "BindingElement": return id !== p.name && id !== p.propertyName;
        case "FunctionDeclaration": case "FunctionExpression":
        case "ClassDeclaration": case "ClassExpression":
        case "MethodDeclaration": case "GetAccessorDeclaration": case "SetAccessorDeclaration":
        case "PropertyDeclaration": case "PropertyAssignment": case "PropertyAccessExpression":
            return id !== p.name;
        case "BreakStatement": case "ContinueStatement": case "LabeledStatement":
            return id !== p.label;
        case "MetaProperty": return false;
        default: return true;
    }
}

// [category, declarationBegin]. Only "pattern" bindings (var/let/const/
// catch, including destructuring) carry the location QV4 compares
// against the access; a destructured binding begins at the outermost
// binding pattern, not at an individual element.
function classify(decl) {
    switch (kindName(decl.kind)) {
        case "FunctionDeclaration": case "FunctionExpression":
            return ["function", decl.name ? decl.name.getStart() : decl.getStart()];
        case "ClassDeclaration": case "ClassExpression":
            return ["class", decl.getStart()];
        case "VariableDeclaration":
            return ["pattern", decl.name ? decl.name.getStart() : decl.getStart()];
        case "BindingElement": {
            let pattern = decl.parent;
            while (["ObjectBindingPattern", "ArrayBindingPattern", "BindingElement"].includes(kindName(pattern.parent?.kind))) {
                pattern = pattern.parent;
            }
            return [kindName(pattern.parent?.kind) === "VariableDeclaration" ? "pattern" : "param", pattern.getStart()];
        }
        case "CatchClause": return ["pattern", decl.getStart()];
        case "Parameter": case "Identifier":
            return ["param", decl.name ? decl.name.getStart() : decl.getStart()];
        default: return ["other", decl.getStart()];
    }
}

function checkFile(api, file) {
    const snapshot = api.updateSnapshot({ openFiles: [file] });
    const project = snapshot.getDefaultProjectForFile(file);
    const sourceFile = project?.program.getSourceFile(file);
    if (!sourceFile) throw new Error(`qv4-lexical-check: no source file for ${file}`);
    const locate = (position) => {
        const { line, character } = sourceFile.getLineAndCharacterOfPosition(position);
        return `${line + 1}:${character + 1}`;
    };
    const references = [];
    (function walk(node) {
        if (!node || typeof node !== "object") return;
        if (kindName(node.kind).startsWith("JSDoc")) return;
        if (node.kind === SyntaxKind.Identifier && isReference(node)) references.push(node);
        node.forEachChild?.((child) => walk(child));
    })(sourceFile);
    const lines = [];
    for (let start = 0; start < references.length; start += 2000) {
        const chunk = references.slice(start, start + 2000);
        const symbols = project.checker.getSymbolAtLocation(chunk);
        chunk.forEach((reference, index) => {
            const shorthand = kindName(reference.parent?.kind) === "ShorthandPropertyAssignment";
            const symbol = shorthand ? project.checker.getResolvedSymbol(reference) : symbols[index];
            if (!symbol?.declarations?.length) return;
            const declarations = symbol.declarations
                .filter((handle) => String(handle.path) === String(sourceFile.path))
                .map((handle) => {
                    const node = sourceFile.getOrCreateNodeAtIndex(handle.index);
                    if (!node) throw new Error(`qv4-lexical-check: undecodable declaration for "${reference.text}" in ${file}`);
                    return classify(node);
                });
            if (!declarations.length) return;
            if (declarations.some(([category]) => category === "function")) return;
            if (declarations.every(([category]) => category === "class" || category === "param")) return;
            const pattern = declarations.filter(([category]) => category === "pattern").sort((a, b) => a[1] - b[1])[0];
            if (!pattern || pattern[1] <= reference.getEnd()) return;
            lines.push(`${file}:${locate(reference.getStart())} Variable "${reference.text}" is used before its declaration at ${locate(pattern[1])}`);
        });
    }
    return lines;
}

const files = process.argv.slice(2);
if (!files.length) {
    process.stderr.write("usage: node tests/qv4-lexical-check.mjs <bundle> [...]\n");
    process.exit(2);
}
const api = new API({});
try {
    for (const file of files) for (const line of checkFile(api, file)) process.stdout.write(`${line}\n`);
} finally {
    api.close();
}
