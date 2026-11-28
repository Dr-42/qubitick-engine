#!/usr/bin/env python3
"""Synthesize D.ATOM declaration nodes from the build's coverage output.

The BT corpus uses ~90 glyphs (A-block vocabulary, set-theory and analysis
symbols) that no D block defines. The engine requires every glyph written to be
declared, so this step reads the build's `coverage.unhomed` lines and writes one
bare declaration node per distinct token (`D.ATOM.N. <name>` + the glyph line).
Idempotent: reruns overwrite the same ids.

Structural tokens that are NOT atoms are filtered here: the latex whitelist of
the engine is exactly what must NOT be synthesized (it is `\frac`'s braces that
made a token, `\begin{pmatrix}` an environment).
"""

import json, re, sys
from pathlib import Path

OUT = Path("/tmp/bt_corpus/Era0/Strata0/Definitions")
MANIFEST = Path("/tmp/atom_ids.json")

# Tokens that are LaTeX scaffolding rather than corpus vocabulary: the braced
# halves of environments and the glue remnants of multi-arg macros.
NOT_ATOMS = {
    r"\begin{pmatrix}", r"\end{pmatrix}", r"\begin{matrix}", r"\end{matrix}",
    r"\begin{cases}", r"\end{cases}", r"\begin{aligned}", r"\end{aligned}",
}

def main():
    src = sys.stdin.read()
    tokens = set()
    for m in re.finditer(r"error\[coverage\.unhomed\]: `([^`]+)`", src):
        tok = m.group(1)
        if tok not in NOT_ATOMS:
            tokens.add(tok)
    tokens = sorted(tokens)
    # A GLUED-FIRST-ARG token (`\frac{S_\Xi(n)}`) declares the BASE command: the
    # lexer reads `\frac{a}{b}` as Apply(frac,[a,b]) and resolves the head
    # `\frac`, which is what must be registered.
    def base_command(tok):
        for fn in (r"\frac", r"\tfrac", r"\dfrac"):
            if tok.startswith(fn + "{"):
                return fn
        return tok
    tokens = {base_command(t) for t in tokens}
    # STABLE ids: a token keeps its manifest number across runs (the unhomed set
    # shrinks as nodes resolve, so a positional id would renumber and collide).
    manifest = {}
    if MANIFEST.exists():
        manifest = json.loads(MANIFEST.read_text())
    n = 0
    for tok in tokens:
        if tok in manifest:
            i = manifest[tok]
        else:
            i = max(manifest.values(), default=0) + 1
            manifest[tok] = i
        # the header NAME is display only and must be unique per scope; the
        # number-backed name can never collide with a D.BT node's glyph name
        nm = f"atom{i}"
        (OUT / f"D_ATOM_{i:02d}_{nm}.qbit").write_text(
            f"D.ATOM.{i:02d}. {nm}\n{tok}\n")
        n += 1
    MANIFEST.write_text(json.dumps(manifest, indent=1))
    print(f"synthesized {n} atom nodes (manifest {len(manifest)})")

if __name__ == "__main__":
    main()