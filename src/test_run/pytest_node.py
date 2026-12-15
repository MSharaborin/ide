"""Find a pytest node ID without importing the user's module."""
import ast
import json
import sys
import tokenize


def find(body, row):
    for node in body:
        if not isinstance(node, (ast.ClassDef, ast.FunctionDef, ast.AsyncFunctionDef)):
            continue
        first = min([node.lineno] + [d.lineno for d in node.decorator_list])
        if first <= row <= node.end_lineno:
            if isinstance(node, ast.ClassDef):
                method = find(node.body, row)
                return node.name + "::" + method if method else None
            return node.name
    return None


path, line = sys.argv[1:]
with tokenize.open(path) as source:
    tree = ast.parse(source.read(), filename=path)
print(json.dumps(find(tree.body, int(line))))
